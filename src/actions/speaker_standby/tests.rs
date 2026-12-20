use super::super::{QuietPeriod, SpeakerStandby};
use super::*;
use crate::actions::SpyDisplay;
use crate::config::Config;
use crate::core::engine::Engine;
use crate::core::types::{FaceResult, State};
use crate::sense::camera::FakeCamera;
use crate::sense::idle::FakeIdle;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;

fn xml_event(message: &str) -> String {
    let mut base64 = [0_u8; 512];
    let mut len = base64.len() as u32;
    unsafe {
        CryptBinaryToStringA(
            message.as_bytes(),
            CRYPT_STRING(CRYPT_STRING_BASE64.0 | CRYPT_STRING_NOCRLF),
            PSTR(base64.as_mut_ptr()),
            &mut len,
        )
        .ok()
        .unwrap();
    }
    let data = std::str::from_utf8(&base64[..len as usize]).unwrap();
    format!(
        "<event name=\"TunnelFromHost\"><map><item name=\"data\"><base64>{data}</base64></item></map></event>"
    )
}

#[test]
fn playing_or_a_gap_restarts_the_full_quiet_period() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let period = Duration::from_secs(1);
    let mut timer = QuietPeriod::default();
    for (ms, quiet) in [
        (0, true),
        (500, true),
        (900, false),
        (1000, true),
        (1500, true),
        (1999, true),
    ] {
        assert!(!timer.ready(at(ms), quiet, period));
    }
    assert!(timer.ready(at(2000), true, period));
    assert!(!timer.ready(at(3500), true, period));
    assert!(!timer.ready(at(3999), true, period));
    assert!(timer.ready(at(4500), true, period));
}

#[test]
fn the_engine_only_arms_standby_in_deep_and_input_cancels_it() {
    let (tx, rx) = mpsc::channel();
    let standby = SpeakerStandby {
        tx,
        revision: Arc::default(),
        armed: None,
    };
    let revision = standby.revision.clone();
    let mut cfg = Config::default();
    cfg.speaker_standby.mu_so_address = "192.168.1.42".into();
    let idle = Arc::new(FakeIdle::new(Duration::from_secs(999)));
    let mut engine = Engine::new(
        cfg,
        idle.clone(),
        Box::new(FakeCamera::new(vec![FaceResult::NoFace; 8])),
        Box::new(SpyDisplay::new()),
    )
    .with_speaker_standby(standby);
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    for seconds in [0, 1, 25, 50] {
        assert_ne!(engine.tick(at(seconds)), State::Deep);
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }
    assert_eq!(engine.tick(at(902)), State::Deep);
    let (armed, config) = rx.try_recv().unwrap();
    assert!(config.is_some());
    assert_eq!(revision.load(Ordering::Acquire), armed);
    idle.set(Duration::ZERO);
    assert_eq!(engine.tick(at(903)), State::Active);
    let (cancelled, config) = rx.try_recv().unwrap();
    assert!(config.is_none());
    assert_ne!(armed, cancelled);
    assert_eq!(revision.load(Ordering::Acquire), cancelled);
}

#[test]
fn a_split_reply_and_a_short_playback_burst_are_both_seen() {
    let now = Instant::now();
    let mut replies = Replies::default();
    let init = xml_event(
        "#NVM PRODUCT MUSO\r\n#NVM GETSTANDBYSTATUS OFF NETWORK\r\n#NVM GETVIEWSTATE STOPPED NA 0 N N NA BT NA NA NA NA\r\n",
    );
    let prefix = init.find("<base64>").unwrap() + 4;
    for bytes in [
        &init.as_bytes()[..prefix],
        &init.as_bytes()[prefix..init.len() - 35],
        &init.as_bytes()[init.len() - 35..],
    ] {
        assert!(!replies.receive(bytes, now).unwrap());
    }
    assert_eq!(replies.playback(now), Playback::Quiet);

    let active = xml_event("#NVM GETVIEWSTATE PLAYING CONNECTING 0 N N NA BT NA NA NA NA\r\n");
    let quiet = xml_event("#NVM GETVIEWSTATE PLAYING PAUSE 0 N N NA BT NA NA NA NA\r\n");
    assert!(
        replies
            .receive(format!("{active}{quiet}").as_bytes(), now)
            .unwrap()
    );
    assert_eq!(replies.playback(now), Playback::Quiet);
    assert_eq!(replies.playback(now + TIMEOUT), Playback::Unknown);
}

#[test]
fn unknown_inputs_cannot_prove_the_speaker_is_quiet() {
    let now = Instant::now();
    let mut replies = Replies::default();
    assert!(replies.status("#NVM PRODUCT UNITI", now).is_err());
    replies.status("#NVM PRODUCT MUSO", now).unwrap();
    replies
        .status("#NVM GETSTANDBYSTATUS OFF NETWORK", now)
        .unwrap();
    assert_eq!(replies.playback(now), Playback::Unknown);
    for input in ["FRONT", "DIGITAL1", "NA"] {
        replies
            .status(
                &format!("#NVM GETVIEWSTATE STOPPED NA 0 N N NA {input}"),
                now,
            )
            .unwrap();
        assert_eq!(replies.playback(now), Playback::Active);
    }
    replies
        .status("#NVM GETSTANDBYSTATUS ON NETWORK", now)
        .unwrap();
    assert_eq!(replies.playback(now), Playback::Standby);
}

#[test]
fn on_bluetooth_the_mu_so_defers_to_the_sender() {
    // Recorded from a Mu-so on firmware 2.01.010 playing over Bluetooth: it
    // reports the input but refuses GETVIEWSTATE.
    let now = Instant::now();
    let mut replies = Replies::default();
    replies
        .receive(
            xml_event(
                "#NVM PRODUCT MUSO\r\n#NVM GETSTANDBYSTATUS OFF NETWORK\r\n#NVM GETINPUT BLUETOOTH\r\n\
                 #NVM ERROR: [11] Command not allowed in current system configuration\r\n",
            )
            .as_bytes(),
            now,
        )
        .unwrap();
    assert_eq!(replies.playback(now), Playback::Bluetooth);
    assert_eq!(replies.playback(now + TIMEOUT), Playback::Unknown);

    // An unsolicited PREAMP carries the input as its fourth field.
    replies
        .status("#NVM PREAMP 22 0 0 UPNP OFF OFF OFF ON", now)
        .unwrap();
    assert_eq!(
        replies.playback(now),
        Playback::Unknown,
        "no view state yet"
    );
    replies
        .status("#NVM GETVIEWSTATE STOPPED NA 0 N N NA UPNP", now)
        .unwrap();
    assert_eq!(replies.playback(now), Playback::Quiet);
    replies
        .status("#NVM PREAMP 22 0 0 BLUETOOTH OFF OFF OFF ON", now)
        .unwrap();
    assert_eq!(replies.playback(now), Playback::Bluetooth);
}

#[test]
fn on_bluetooth_btstatus_says_whether_any_sender_is_playing() {
    // Recorded from the owner's Mu-so on 19 Dec 2026, phone streaming over
    // Bluetooth, then a gap between tracks, then nothing connected.
    let now = Instant::now();
    let mut replies = Replies::default();
    for line in [
        "#NVM PRODUCT MUSO",
        "#NVM GETSTANDBYSTATUS OFF NETWORK",
        "#NVM GETINPUT BLUETOOTH",
    ] {
        replies.status(line, now).unwrap();
    }
    assert_eq!(replies.playback(now), Playback::Bluetooth);
    for (line, busy, playback) in [
        (
            "#NVM BTSTATUS READY CON PLAYING AAC OPEN",
            true,
            Playback::Active,
        ),
        (
            "#NVM BTSTATUS READY CON STOPPED AAC OPEN",
            false,
            Playback::Quiet,
        ),
        (
            "#NVM BTSTATUS READY PAIR STOPPED NONE OPEN",
            false,
            Playback::Quiet,
        ),
    ] {
        assert_eq!(replies.status(line, now).unwrap(), busy, "{line}");
        assert_eq!(replies.playback(now), playback, "{line}");
    }
    assert_eq!(replies.playback(now + TIMEOUT), Playback::Unknown);
}

#[test]
fn standby_is_held_until_both_windows_and_the_speaker_are_quiet() {
    use super::super::hold_reason;
    assert_eq!(hold_reason(true, true, Playback::Quiet, false), None);
    assert_eq!(hold_reason(true, true, Playback::Bluetooth, true), None);
    for (found, windows_quiet, playback, pc) in [
        (false, true, Playback::Quiet, false),
        (true, false, Playback::Quiet, true),
        (true, true, Playback::Active, false),
        (true, true, Playback::Bluetooth, false),
        (true, true, Playback::Unknown, true),
    ] {
        assert!(hold_reason(found, windows_quiet, playback, pc).is_some());
    }
}

#[test]
fn a_standby_change_is_accepted_or_refused() {
    let now = Instant::now();
    let mut replies = Replies::default();
    assert!(replies.status("#NVM SETSTANDBY FAILED", now).is_err());
    assert!(!replies.standby_accepted);
    replies.status("#NVM SETSTANDBY OK", now).unwrap();
    assert!(replies.standby_accepted);
}

#[test]
fn the_first_generation_wire_command_requests_network_standby() {
    assert_eq!(
        tunnel_xml(STANDBY_ON, 4).unwrap(),
        "<command><name>TunnelToHost</name><id>4</id><map><item><name>data</name>\
         <base64>Kk5WTSBTRVRTVEFOREJZIE9ODQ==\n</base64></item></map></command>",
    );
}

/// Sends a real Mu-so to standby and wakes it again, so the protocol can be
/// checked against the hardware rather than only against recorded replies.
/// Run alone, with the speaker's address: `VISOR_MUSO_IP=192.168.1.136 cargo
/// test --lib a_real_mu_so_goes_to_standby_and_wakes -- --ignored --nocapture`
#[test]
#[ignore = "sends a real speaker to standby and back; needs VISOR_MUSO_IP"]
fn a_real_mu_so_goes_to_standby_and_wakes() {
    let ip: Ipv4Addr = std::env::var("VISOR_MUSO_IP")
        .expect("set VISOR_MUSO_IP")
        .parse()
        .expect("VISOR_MUSO_IP is an IPv4 address");
    let mut speaker = MuSo::connect(ip).expect("connect");
    let settle = |speaker: &mut MuSo, until: fn(Playback) -> bool| {
        let deadline = Instant::now() + std::time::Duration::from_secs(6);
        loop {
            let state = speaker.playback(Instant::now()).expect("status");
            if until(state) || Instant::now() >= deadline {
                return state;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    };
    let before = settle(&mut speaker, |s| s != Playback::Unknown);
    println!("before: {before:?}");
    speaker.standby().expect("send standby");
    let after = settle(&mut speaker, |s| s == Playback::Standby);
    println!("after: {after:?}");
    assert_eq!(after, Playback::Standby);
    drop(speaker);
    if let Err(error) = MuSo::wake(ip) {
        panic!("wake: {error:?}");
    }
    // While it starts up the Mu-so leaves status queries unanswered.
    std::thread::sleep(Duration::from_secs(5));
    let mut speaker = MuSo::connect(ip).expect("reconnect");
    let woken = settle(&mut speaker, |s| {
        !matches!(s, Playback::Unknown | Playback::Standby)
    });
    println!("woken: {woken:?}");
    assert_ne!(woken, Playback::Standby);
}

/// Takes a real Mu-so out of standby. Run with VISOR_MUSO_IP set.
#[test]
#[ignore = "wakes a real speaker; needs VISOR_MUSO_IP"]
fn a_real_mu_so_wakes() {
    let ip: Ipv4Addr = std::env::var("VISOR_MUSO_IP")
        .expect("set VISOR_MUSO_IP")
        .parse()
        .unwrap();
    let start = Instant::now();
    let result = MuSo::wake(ip);
    println!("wake after {:?}: {result:?}", start.elapsed());
    result.unwrap();
}

/// Read-only: prints what a real Mu-so says for 8 s, raw and decoded, and
/// what VISOR makes of it. Never sends standby. Run with VISOR_MUSO_IP set,
/// `-- --ignored --nocapture`.
#[test]
#[ignore = "talks to a real speaker; needs VISOR_MUSO_IP"]
fn a_real_mu_so_reports_what_it_is_playing() {
    use std::io::{Read, Write};
    let ip: Ipv4Addr = std::env::var("VISOR_MUSO_IP")
        .expect("set VISOR_MUSO_IP")
        .parse()
        .unwrap();
    let mut socket = std::net::TcpStream::connect((ip, 15555)).expect("connect");
    socket
        .set_read_timeout(Some(std::time::Duration::from_millis(300)))
        .unwrap();
    let hello = command_xml(
        "RequestAPIVersion",
        1,
        "<map><item><name>module</name><string>NAIM</string></item>\
         <item><name>version</name><string>1</string></item></map>",
    );
    socket.write_all(hello.as_bytes()).unwrap();
    let mut id = 1;
    let mut send = |socket: &mut std::net::TcpStream, cmd: &str| {
        id += 1;
        socket
            .write_all(tunnel_xml(cmd, id).unwrap().as_bytes())
            .unwrap();
    };
    send(&mut socket, "PRODUCT");
    send(&mut socket, "SETUNSOLICITED ON");
    let mut replies = Replies::default();
    let mut raw = Vec::new();
    let start = Instant::now();
    let mut next_query = start;
    while start.elapsed() < std::time::Duration::from_secs(8) {
        if Instant::now() >= next_query {
            next_query += std::time::Duration::from_secs(1);
            let queries = std::env::var("VISOR_MUSO_QUERY")
                .unwrap_or_else(|_| "GETSTANDBYSTATUS,GETVIEWSTATE".into());
            for q in queries.split(',') {
                send(&mut socket, q.trim());
            }
        }
        let mut buf = [0_u8; 4096];
        match socket.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);

                replies.receive(&buf[..n], Instant::now()).unwrap();
            }
            Err(_) => {}
        }
    }
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    if let Ok(mut out) = super::super::audio::OutputWatch::new("Mu-so") {
        let quiet: Vec<bool> = (0..6)
            .map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                out.quiet(Instant::now()).unwrap_or(true)
            })
            .collect();
        println!("windows output quiet samples: {quiet:?}");
    } else {
        println!("windows output \"Mu-so\" not found");
    }
    let text = String::from_utf8_lossy(&raw);
    for chunk in text.split("<base64>").skip(1) {
        let b64 = chunk.split("</base64>").next().unwrap_or("").trim();
        let mut out = vec![0_u8; b64.len()];
        let mut len = out.len() as u32;
        unsafe {
            CryptStringToBinaryA(
                b64.as_bytes(),
                CRYPT_STRING_BASE64,
                Some(out.as_mut_ptr()),
                &mut len,
                None,
                None,
            )
            .ok();
        }
        println!("line: {:?}", String::from_utf8_lossy(&out[..len as usize]));
    }
    println!(
        "non-base64 xml sample: {:?}",
        text.chars().take(600).collect::<String>()
    );
    println!(
        "parsed: identified={} standby={:?} quiet={} view_seen={} -> {:?}",
        replies.identified,
        replies.standby,
        replies.quiet,
        replies.last_view.is_some(),
        replies.playback(Instant::now())
    );
}

/// Read-only: what VISOR's own standby check decides about a real Mu-so right
/// now. Never sends standby. Run with VISOR_MUSO_IP set.
#[test]
#[ignore = "talks to a real speaker; needs VISOR_MUSO_IP"]
fn a_real_mu_so_verdict() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    let ip: Ipv4Addr = std::env::var("VISOR_MUSO_IP")
        .expect("set VISOR_MUSO_IP")
        .parse()
        .unwrap();
    let mut speaker = MuSo::connect(ip).expect("connect");
    let mut output = super::super::audio::OutputWatch::new("Mu-so").expect("audio");
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(250));
        let now = Instant::now();
        let playback = speaker.playback(now).expect("status");
        let windows_quiet = output.quiet(now).expect("meter");
        seen.push((playback, windows_quiet, output.connected()));
    }
    seen.dedup();
    println!("(Mu-so says, Windows quiet, PC connected): {seen:?}");
}
