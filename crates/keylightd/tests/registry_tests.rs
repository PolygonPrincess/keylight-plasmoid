use keylight_core::config::{Config, DiscoveredWhenDisabled, Settings};
use keylight_core::device::{LightInfo, LightState, ProbeErrorKind};
use keylightd::mdns::{build_ptr_query, MdnsCache, MdnsEvent};
use keylightd::registry::{resolve_id_fallback, DeviceRegistry};
use simple_dns::rdata::{RData, A, PTR, SRV};
use simple_dns::{Name, Packet, ResourceRecord, CLASS};
use std::collections::HashSet;
use std::io::Write;
use std::net::Ipv4Addr;
use tempfile::NamedTempFile;

fn build_mdns_announce_packet(instance: &str, host: &str, ip: Ipv4Addr, port: u16) -> Vec<u8> {
    let mut pkt = Packet::new_reply(0);
    pkt.answers.push(ResourceRecord::new(
        Name::new("_elg._tcp.local").unwrap(),
        CLASS::IN,
        120,
        RData::PTR(PTR(Name::new(instance).unwrap())),
    ));
    pkt.additional_records.push(ResourceRecord::new(
        Name::new(instance).unwrap(),
        CLASS::IN,
        120,
        RData::SRV(SRV {
            priority: 0,
            weight: 0,
            port,
            target: Name::new(host).unwrap(),
        }),
    ));
    pkt.additional_records.push(ResourceRecord::new(
        Name::new(host).unwrap(),
        CLASS::IN,
        120,
        RData::A(A { address: ip.into() }),
    ));
    pkt.build_bytes_vec().unwrap()
}

#[test]
fn mdns_cache_tracks_discovery_and_ip_changes() {
    let mut cache = MdnsCache::new();
    let pkt1 = build_mdns_announce_packet(
        "keylight-left._elg._tcp.local",
        "keylight-left.local",
        Ipv4Addr::new(192, 168, 1, 20),
        9123,
    );
    let (events1, _) = cache.ingest_packet(&pkt1);
    assert_eq!(
        events1,
        vec![MdnsEvent::ServiceUp {
            instance: "keylight-left._elg._tcp.local".to_string(),
            host: "keylight-left.local".to_string(),
            ip: Ipv4Addr::new(192, 168, 1, 20),
            port: 9123,
        }]
    );

    // Same IP again -> no duplicate event.
    let (events_dup, _) = cache.ingest_packet(&pkt1);
    assert!(events_dup.is_empty());

    // DHCP IP change -> emits ServiceUp with new IP.
    let pkt2 = build_mdns_announce_packet(
        "keylight-left._elg._tcp.local",
        "keylight-left.local",
        Ipv4Addr::new(192, 168, 1, 99),
        9123,
    );
    let (events2, _) = cache.ingest_packet(&pkt2);
    assert_eq!(
        events2,
        vec![MdnsEvent::ServiceUp {
            instance: "keylight-left._elg._tcp.local".to_string(),
            host: "keylight-left.local".to_string(),
            ip: Ipv4Addr::new(192, 168, 1, 99),
            port: 9123,
        }]
    );
}

#[test]
fn id_fallback_chain_uses_accessory_info_then_arp_then_ip() {
    let mut arp_file = NamedTempFile::new().unwrap();
    writeln!(
        arp_file,
        "IP address       HW type     Flags       HW address            Mask     Device"
    )
    .unwrap();
    writeln!(
        arp_file,
        "192.168.1.40     0x1         0x2         aa:bb:cc:11:22:33     *        wlan0"
    )
    .unwrap();
    writeln!(
        arp_file,
        "192.168.1.41     0x1         0x0         00:00:00:00:00:00     *        wlan0"
    )
    .unwrap();

    // 1. Probed ID wins.
    assert_eq!(
        resolve_id_fallback(Some("de:ad:be:ef:00:01"), "192.168.1.40", arp_file.path()),
        "DEADBEEF0001"
    );
    // 2. ARP MAC fallback.
    assert_eq!(
        resolve_id_fallback(None, "192.168.1.40", arp_file.path()),
        "AABBCC112233"
    );
    // 3. IP placeholder fallback when ARP incomplete or absent.
    assert_eq!(
        resolve_id_fallback(None, "192.168.1.41", arp_file.path()),
        "IP_192_168_1_41"
    );
}

#[test]
fn deduplication_placeholder_promotion_and_ip_reuse() {
    let mut cfg = Config::default();
    let mut reg = DeviceRegistry::new();

    // 1. Add offline manual light with IP placeholder.
    reg.upsert_manual(
        &mut cfg,
        "IP_192_168_1_50".to_string(),
        "192.168.1.50".to_string(),
        9123,
        "Left Light".to_string(),
        None,
        None,
        Some((ProbeErrorKind::Unreachable, "offline".to_string())),
    );
    assert_eq!(reg.len(), 1);

    // 2. Light A resolves via mDNS at 192.168.1.50 -> promotes placeholder, keeps manual flag!
    let info_a = LightInfo {
        id: "AAAAAAAAAAAA".to_string(),
        product_name: "Elgato Key Light".to_string(),
        display_name: "Key Light A".to_string(),
        firmware_version: None,
        hardware_board_type: None,
    };
    reg.upsert_discovered(
        &mut cfg,
        "light-a._elg._tcp.local",
        "192.168.1.50",
        9123,
        "AAAAAAAAAAAA",
        Some(&info_a),
        Some(LightState {
            on: true,
            brightness: 50,
            temperature: 200,
        }),
        None,
    );
    assert_eq!(reg.len(), 1);
    let rec_a = reg.get("AAAAAAAAAAAA").unwrap();
    assert!(rec_a.is_manual);
    assert!(rec_a.is_discovered);
    assert!(rec_a.online);

    // 3. Light B appears on 192.168.1.50 (IP reuse!) -> Light A marked MacMismatch, no merge!
    let info_b = LightInfo {
        id: "BBBBBBBBBBBB".to_string(),
        product_name: "Elgato Key Light".to_string(),
        display_name: "Key Light B".to_string(),
        firmware_version: None,
        hardware_board_type: None,
    };
    reg.upsert_discovered(
        &mut cfg,
        "light-b._elg._tcp.local",
        "192.168.1.50",
        9123,
        "BBBBBBBBBBBB",
        Some(&info_b),
        Some(LightState::default()),
        None,
    );
    assert_eq!(reg.len(), 2);
    let rec_a_after = reg.get("AAAAAAAAAAAA").unwrap();
    assert!(!rec_a_after.online);
    assert_eq!(rec_a_after.error_kind, Some(ProbeErrorKind::MacMismatch));

    // 4. Removing manual entry on a light that is also discovered keeps it visible as discovered.
    reg.upsert_manual(
        &mut cfg,
        "BBBBBBBBBBBB".to_string(),
        "192.168.1.50".to_string(),
        9123,
        "Key Light B".to_string(),
        Some(&info_b),
        Some(LightState::default()),
        None,
    );
    assert!(reg.remove_manual(&mut cfg, "BBBBBBBBBBBB"));
    let rec_b = reg.get("BBBBBBBBBBBB").unwrap();
    assert!(!rec_b.is_manual);
    assert!(rec_b.is_discovered);
}

#[test]
fn disabling_discovery_hides_or_dims_discovered_only_but_never_manual() {
    let mut cfg = Config::default();
    let mut reg = DeviceRegistry::new();

    let info_disc = LightInfo {
        id: "111111111111".to_string(),
        product_name: "Elgato Key Light".to_string(),
        display_name: "Discovered Only".to_string(),
        firmware_version: None,
        hardware_board_type: None,
    };
    reg.upsert_discovered(
        &mut cfg,
        "disc._elg._tcp.local",
        "192.168.1.60",
        9123,
        "111111111111",
        Some(&info_disc),
        Some(LightState {
            on: true,
            brightness: 60,
            temperature: 200,
        }),
        None,
    );

    let info_man = LightInfo {
        id: "222222222222".to_string(),
        product_name: "Elgato Key Light".to_string(),
        display_name: "Manual Light".to_string(),
        firmware_version: None,
        hardware_board_type: None,
    };
    reg.upsert_manual(
        &mut cfg,
        "222222222222".to_string(),
        "192.168.1.61".to_string(),
        9123,
        "Manual Light".to_string(),
        Some(&info_man),
        Some(LightState {
            on: true,
            brightness: 80,
            temperature: 250,
        }),
        None,
    );

    let mut settings = Settings {
        discovery_enabled: false,
        discovered_when_disabled: DiscoveredWhenDisabled::Hide,
        ..Settings::default()
    };
    let snap_hide = reg.build_snapshot("inst-1".to_string(), 1, &settings);
    assert_eq!(snap_hide.lights.len(), 1);
    assert_eq!(snap_hide.lights[0].id, "222222222222");
    assert!(!snap_hide.lights[0].dimmed);

    settings.discovered_when_disabled = DiscoveredWhenDisabled::Dim;
    let snap_dim = reg.build_snapshot("inst-1".to_string(), 2, &settings);
    assert_eq!(snap_dim.lights.len(), 2);
    let disc_snap = snap_dim
        .lights
        .iter()
        .find(|l| l.id == "111111111111")
        .unwrap();
    let man_snap = snap_dim
        .lights
        .iter()
        .find(|l| l.id == "222222222222")
        .unwrap();
    assert!(disc_snap.dimmed);
    assert!(!man_snap.dimmed);
}

#[test]
fn mdns_qu_query_and_offline_reprobe_recovery() {
    let qu_bytes = build_ptr_query("_elg._tcp.local", true).unwrap();
    let qu_pkt = Packet::parse(&qu_bytes).unwrap();
    assert_eq!(qu_pkt.questions.len(), 1);
    assert!(qu_pkt.questions[0].unicast_response);

    let mc_bytes = build_ptr_query("_elg._tcp.local", false).unwrap();
    let mc_pkt = Packet::parse(&mc_bytes).unwrap();
    assert!(!mc_pkt.questions[0].unicast_response);

    let mut cache = MdnsCache::new();
    let pkt = build_mdns_announce_packet(
        "keylight-reprobe._elg._tcp.local",
        "keylight-reprobe.local",
        Ipv4Addr::new(192, 168, 1, 77),
        9123,
    );
    let (ev1, _) = cache.ingest_packet(&pkt);
    assert_eq!(ev1.len(), 1);

    // Same packet while online -> suppressed.
    let (ev2, _) = cache.ingest_packet(&pkt);
    assert!(ev2.is_empty());

    // Same packet while instance is marked offline -> re-emits ServiceUp for recovery.
    let mut offline = HashSet::new();
    offline.insert("keylight-reprobe._elg._tcp.local".to_string());
    let (ev3, _) = cache.ingest_packet_with_offline(&pkt, &offline);
    assert_eq!(ev3.len(), 1);
}
