use simple_dns::rdata::RData;
use simple_dns::{Name, Packet, Question, CLASS, QCLASS, QTYPE, TYPE};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch, Notify};
use tracing::{debug, info, warn};

pub const ELGATO_SERVICE_TYPE: &str = "_elg._tcp.local";
const MDNS_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const ON_DEMAND_DEBOUNCE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdnsEvent {
    ServiceUp {
        instance: String,
        host: String,
        ip: Ipv4Addr,
        port: u16,
    },
    ServiceDown {
        instance: String,
    },
}

/// Pure mDNS packet state machine for `_elg._tcp.local.` (IPv4).
#[derive(Debug, Default)]
pub struct MdnsCache {
    ptrs: HashSet<String>,
    srvs: HashMap<String, (String, u16)>,
    addrs: HashMap<String, Ipv4Addr>,
    resolved: HashMap<String, (Ipv4Addr, u16)>,
}

impl MdnsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingest a raw mDNS DNS packet, returning discovered/updated/removed events and follow-up query names.
    pub fn ingest_packet(&mut self, bytes: &[u8]) -> (Vec<MdnsEvent>, Vec<String>) {
        self.ingest_packet_with_offline(bytes, &HashSet::new())
    }

    /// Ingest a raw mDNS DNS packet, re-emitting `ServiceUp` for any instance currently in `offline_instances`.
    pub fn ingest_packet_with_offline(
        &mut self,
        bytes: &[u8],
        offline_instances: &HashSet<String>,
    ) -> (Vec<MdnsEvent>, Vec<String>) {
        let Ok(packet) = Packet::parse(bytes) else {
            return (Vec::new(), Vec::new());
        };

        let mut events = Vec::new();
        let mut touched_instances: HashSet<String> = HashSet::new();
        let mut touched_hosts: HashSet<String> = HashSet::new();

        for rr in packet
            .answers
            .iter()
            .chain(packet.additional_records.iter())
        {
            let name = normalize_dns_name(&rr.name.to_string());
            match &rr.rdata {
                RData::PTR(ptr) if name == ELGATO_SERVICE_TYPE => {
                    let instance = normalize_dns_name(&ptr.0.to_string());
                    if rr.ttl == 0 {
                        self.ptrs.remove(&instance);
                        self.srvs.remove(&instance);
                        if self.resolved.remove(&instance).is_some() {
                            events.push(MdnsEvent::ServiceDown { instance });
                        }
                    } else {
                        self.ptrs.insert(instance.clone());
                        touched_instances.insert(instance);
                    }
                }
                RData::SRV(srv) => {
                    if self.ptrs.contains(&name) || name.ends_with(ELGATO_SERVICE_TYPE) {
                        if rr.ttl == 0 {
                            self.srvs.remove(&name);
                            if self.resolved.remove(&name).is_some() {
                                events.push(MdnsEvent::ServiceDown { instance: name });
                            }
                        } else {
                            self.ptrs.insert(name.clone());
                            let target = normalize_dns_name(&srv.target.to_string());
                            self.srvs.insert(name.clone(), (target, srv.port));
                            touched_instances.insert(name);
                        }
                    }
                }
                RData::A(a) => {
                    let ip = Ipv4Addr::from(a.address);
                    if rr.ttl == 0 {
                        self.addrs.remove(&name);
                    } else {
                        self.addrs.insert(name.clone(), ip);
                        touched_hosts.insert(name);
                    }
                }
                _ => {}
            }
        }

        // Any instance referencing a host whose A record changed should also be re-evaluated.
        for (inst, (host, _)) in &self.srvs {
            if touched_hosts.contains(host) {
                touched_instances.insert(inst.clone());
            }
        }

        let mut followups = Vec::new();
        for inst in touched_instances {
            if !self.ptrs.contains(&inst) {
                continue;
            }
            match self.srvs.get(&inst) {
                Some((host, port)) => {
                    if let Some(&ip) = self.addrs.get(host) {
                        let next = (ip, *port);
                        let is_offline = offline_instances.contains(&inst);
                        if is_offline || self.resolved.get(&inst) != Some(&next) {
                            self.resolved.insert(inst.clone(), next);
                            events.push(MdnsEvent::ServiceUp {
                                instance: inst,
                                host: host.clone(),
                                ip,
                                port: *port,
                            });
                        }
                    } else {
                        followups.push(host.clone());
                    }
                }
                None => {
                    followups.push(inst);
                }
            }
        }

        (events, followups)
    }

    pub fn clear(&mut self) {
        self.ptrs.clear();
        self.srvs.clear();
        self.addrs.clear();
        self.resolved.clear();
    }
}

fn normalize_dns_name(raw: &str) -> String {
    raw.trim_end_matches('.').to_ascii_lowercase()
}

pub fn build_ptr_query(service_type: &str, unicast_response: bool) -> Option<Vec<u8>> {
    let mut packet = Packet::new_query(0);
    let name = Name::new(service_type).ok()?;
    packet.questions.push(Question::new(
        name,
        QTYPE::TYPE(TYPE::PTR),
        QCLASS::CLASS(CLASS::IN),
        unicast_response,
    ));
    packet.build_bytes_vec().ok()
}

pub fn build_any_query(target: &str, unicast_response: bool) -> Option<Vec<u8>> {
    let mut packet = Packet::new_query(0);
    let name = Name::new(target).ok()?;
    packet.questions.push(Question::new(
        name,
        QTYPE::ANY,
        QCLASS::CLASS(CLASS::IN),
        unicast_response,
    ));
    packet.build_bytes_vec().ok()
}

fn ipv4_multicast_interfaces() -> Vec<Ipv4Addr> {
    let mut addrs = Vec::new();
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return addrs;
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            let flags = ifa.ifa_flags as i32;
            let is_up = (flags & libc::IFF_UP) != 0;
            let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
            let is_multicast = (flags & libc::IFF_MULTICAST) != 0;
            if is_up && !is_loopback && is_multicast && !ifa.ifa_addr.is_null() {
                if (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if !addrs.contains(&ip) {
                        addrs.push(ip);
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    addrs
}

fn create_mdns_socket() -> std::io::Result<(UdpSocket, bool, HashSet<Ipv4Addr>)> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    unsafe {
        let optval: libc::c_int = 1;
        use std::os::unix::io::AsRawFd;
        let _ = libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEPORT,
            &optval as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
    socket.set_nonblocking(true)?;
    let _ = socket.set_multicast_ttl_v4(255);
    let _ = socket.set_multicast_loop_v4(true);

    let mut using_ephemeral = false;
    let bind_5353 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT));
    if let Err(e) = socket.bind(&bind_5353.into()) {
        warn!("failed to bind mDNS 0.0.0.0:5353 ({e}), falling back to ephemeral port with QU");
        let bind_ephemeral = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
        socket.bind(&bind_ephemeral.into())?;
        using_ephemeral = true;
    }

    let mut joined = HashSet::new();
    let ifaces = ipv4_multicast_interfaces();
    if ifaces.is_empty() {
        let _ = socket.join_multicast_v4(&MDNS_MULTICAST_ADDR, &Ipv4Addr::UNSPECIFIED);
    } else {
        for iface_ip in ifaces {
            match socket.join_multicast_v4(&MDNS_MULTICAST_ADDR, &iface_ip) {
                Ok(()) => {
                    joined.insert(iface_ip);
                }
                Err(e) => {
                    debug!("join_multicast_v4 failed on {iface_ip}: {e}");
                }
            }
        }
    }

    let std_sock: std::net::UdpSocket = socket.into();
    Ok((UdpSocket::from_std(std_sock)?, using_ephemeral, joined))
}

/// Send an mDNS query directly from `main_socket` (preserving source port 5353 when bound)
/// across every active multicast-capable IPv4 interface via `IP_MULTICAST_IF`.
async fn send_query_all_interfaces(
    main_socket: &UdpSocket,
    joined_ifaces: &mut HashSet<Ipv4Addr>,
    pkt: &[u8],
    dest: SocketAddr,
) -> Vec<Ipv4Addr> {
    let ifaces = ipv4_multicast_interfaces();
    let mut sent_ifaces = Vec::new();
    let sock_ref = SockRef::from(main_socket);

    for iface_ip in ifaces {
        if !joined_ifaces.contains(&iface_ip) {
            if sock_ref.join_multicast_v4(&MDNS_MULTICAST_ADDR, &iface_ip).is_ok() {
                joined_ifaces.insert(iface_ip);
            }
        }
        if let Err(e) = sock_ref.set_multicast_if_v4(&iface_ip) {
            debug!("set_multicast_if_v4 failed on {iface_ip}: {e}");
            continue;
        }
        match main_socket.send_to(pkt, dest).await {
            Ok(_) => sent_ifaces.push(iface_ip),
            Err(e) => debug!("mDNS send_to failed on {iface_ip}: {e}"),
        }
    }

    if sent_ifaces.is_empty() {
        let _ = sock_ref.set_multicast_if_v4(&Ipv4Addr::UNSPECIFIED);
        if main_socket.send_to(pkt, dest).await.is_ok() {
            sent_ifaces.push(Ipv4Addr::UNSPECIFIED);
        }
    }

    sent_ifaces
}

/// Spawn the background IPv4 mDNS browser for `_elg._tcp.local.`.
pub fn spawn_mdns_browser<F>(
    discovery_enabled: Arc<AtomicBool>,
    offline_instances_fn: F,
    query_notify: Arc<Notify>,
    event_tx: mpsc::Sender<MdnsEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()>
where
    F: Fn() -> HashSet<String> + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let (socket, using_ephemeral, mut joined_ifaces) = match create_mdns_socket() {
            Ok(tuple) => (Arc::new(tuple.0), tuple.1, tuple.2),
            Err(e) => {
                warn!("mDNS browser disabled (socket error: {e})");
                return;
            }
        };

        let local_addr = socket
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        info!(
            "mDNS browser listening on {local_addr} for {ELGATO_SERVICE_TYPE} (ephemeral={using_ephemeral}, joined_ifaces={joined_ifaces:?})"
        );

        let multicast_dest = SocketAddr::V4(SocketAddrV4::new(MDNS_MULTICAST_ADDR, MDNS_PORT));
        let mut cache = MdnsCache::new();
        let mut buf = vec![0u8; 4096];

        // Query burst schedule: immediate, +2s, +5s, then every 60s.
        let mut next_query_at = tokio::time::Instant::now();
        let mut last_query_sent: Option<tokio::time::Instant> = None;
        let mut burst_step: u8 = 0;
        let mut was_enabled = discovery_enabled.load(Ordering::Relaxed);

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let enabled = discovery_enabled.load(Ordering::Relaxed);
            if enabled && !was_enabled {
                cache.clear();
                burst_step = 0;
                next_query_at = tokio::time::Instant::now();
            }
            was_enabled = enabled;

            if enabled && tokio::time::Instant::now() >= next_query_at {
                if let Some(pkt) = build_ptr_query(ELGATO_SERVICE_TYPE, using_ephemeral) {
                    let sent_ifaces = send_query_all_interfaces(
                        &socket,
                        &mut joined_ifaces,
                        &pkt,
                        multicast_dest,
                    )
                    .await;
                    last_query_sent = Some(tokio::time::Instant::now());
                    info!(
                        "sent mDNS PTR query for {ELGATO_SERVICE_TYPE} on interfaces: {sent_ifaces:?} (unicast_response={using_ephemeral})"
                    );
                }
                let delay = match burst_step {
                    0 => {
                        burst_step = 1;
                        Duration::from_secs(2)
                    }
                    1 => {
                        burst_step = 2;
                        Duration::from_secs(3)
                    }
                    _ => Duration::from_secs(60),
                };
                next_query_at = tokio::time::Instant::now() + delay;
            }

            let sleep_dur = if enabled {
                next_query_at.saturating_duration_since(tokio::time::Instant::now())
            } else {
                Duration::from_secs(1)
            };

            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = query_notify.notified() => {
                    if discovery_enabled.load(Ordering::Relaxed) {
                        let debounced = last_query_sent
                            .map(|t| t.elapsed() < ON_DEMAND_DEBOUNCE)
                            .unwrap_or(false);
                        if !debounced {
                            if let Some(pkt) = build_ptr_query(ELGATO_SERVICE_TYPE, using_ephemeral) {
                                let sent_ifaces = send_query_all_interfaces(
                                    &socket,
                                    &mut joined_ifaces,
                                    &pkt,
                                    multicast_dest,
                                )
                                .await;
                                last_query_sent = Some(tokio::time::Instant::now());
                                info!(
                                    "sent on-demand mDNS PTR query for {ELGATO_SERVICE_TYPE} on interfaces: {sent_ifaces:?} (unicast_response={using_ephemeral})"
                                );
                            }
                        }
                    }
                }
                recv_res = socket.recv_from(&mut buf) => {
                    match recv_res {
                        Ok((len, _peer)) => {
                            if !discovery_enabled.load(Ordering::Relaxed) {
                                continue;
                            }
                            let offline = offline_instances_fn();
                            let (events, followups) = cache.ingest_packet_with_offline(&buf[..len], &offline);
                            for target in followups {
                                if let Some(q) = build_any_query(&target, using_ephemeral) {
                                    let _ = send_query_all_interfaces(
                                        &socket,
                                        &mut joined_ifaces,
                                        &q,
                                        multicast_dest,
                                    )
                                    .await;
                                }
                            }
                            for ev in events {
                                if event_tx.send(ev).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Err(e) => {
                            debug!("mDNS recv error: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
                _ = tokio::time::sleep(sleep_dur) => {}
            }
        }
    })
}
