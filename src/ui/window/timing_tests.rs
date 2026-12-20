//! Timing measurements for the window: input latency through the pump,
//! paint and upload cost, config save. Ignored; run with --nocapture.

use super::*;

use super::tests::{frame, window};

/// Delay between a message being posted to the window from another thread and
/// a pump built like `ui::tray::run` picking it up, in ms: (mean, max).
fn pump_latency(wait: impl Fn()) -> (f64, f64) {
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, PostMessageW};
    const PING: u32 = 0x0400 + 7; // WM_USER + 7
    let w = window(Theme::Dark);
    let hwnd = w.hwnd.0 as isize;
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let poster = {
        let sent = sent.clone();
        std::thread::spawn(move || {
            for i in 0..24u64 {
                std::thread::sleep(std::time::Duration::from_millis(37 + i * 11 % 60));
                sent.lock().unwrap().push(std::time::Instant::now());
                // SAFETY: the window outlives this thread, which is joined
                // before the window is dropped.
                unsafe {
                    let _ = PostMessageW(HWND(hwnd as *mut _), PING, WPARAM(0), LPARAM(0));
                }
            }
        })
    };
    let mut got = Vec::new();
    let start = std::time::Instant::now();
    while got.len() < 24 && start.elapsed() < std::time::Duration::from_secs(10) {
        let mut msg = MSG::default();
        // SAFETY: a standard message pump on the thread that owns the window.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == PING {
                got.push(std::time::Instant::now());
            }
        }
        wait();
    }
    poster.join().unwrap();
    let sent = sent.lock().unwrap();
    let delays: Vec<f64> = sent
        .iter()
        .zip(&got)
        .map(|(s, g)| g.duration_since(*s).as_secs_f64() * 1000.0)
        .collect();
    let mean = delays.iter().sum::<f64>() / delays.len() as f64;
    (mean, delays.iter().cloned().fold(0.0, f64::max))
}

#[test]
#[ignore = "timing measurement; run with --nocapture"]
fn measure_input_latency_paint_and_save_cost() {
    let slept = pump_latency(|| std::thread::sleep(std::time::Duration::from_millis(250)));
    let waited =
        pump_latency(|| crate::ui::tray::wait_for_messages(std::time::Duration::from_millis(250)));
    println!(
        "pump latency, sleep(250): mean {:.1} ms, max {:.1} ms",
        slept.0, slept.1
    );
    println!(
        "pump latency, message wait: mean {:.1} ms, max {:.1} ms",
        waited.0, waited.1
    );

    let w = window(Theme::Dark);
    w.set_preview_state(true);
    w.set_frame(frame(640, 480, 120));
    w.paint();
    let start = std::time::Instant::now();
    for _ in 0..50 {
        w.set_frame(frame(640, 480, 120));
        w.paint();
    }
    println!(
        "paint with a new 640x480 frame: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0 / 50.0
    );

    let start = std::time::Instant::now();
    for _ in 0..50 {
        w.paint();
    }
    println!(
        "paint, same frame: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0 / 50.0
    );
    let f = frame(640, 480, 120);
    let start = std::time::Instant::now();
    for _ in 0..50 {
        w.frame_fresh.set(true);
        let r = w.renderer.borrow();
        let _ = w.upload(&r.as_ref().unwrap().target, &f);
    }
    println!(
        "upload of a 640x480 frame: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0 / 50.0
    );

    let dir = std::env::temp_dir().join("visor-latency-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    let cfg = crate::config::Config::default();
    let start = std::time::Instant::now();
    for _ in 0..20 {
        cfg.save(&path).unwrap();
    }
    println!(
        "config save: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0 / 20.0
    );
    let _ = std::fs::remove_file(&path);
}
