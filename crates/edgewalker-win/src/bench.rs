//! `edgewalker bench`: link benchmark with synthetic ping frames only.
//! Measures RTT distribution, jitter, loss and sustained frame rate over the
//! real encrypted BLE link. Sends no input and records no input.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edgewalker_core::protocol::Msg;
use edgewalker_core::stats::LatencyStats;

use crate::ble::{self, LinkEvent};

pub fn run(args: &[String]) -> Result<(), String> {
    let mut count = 2000u32;
    let mut rate = 125u32;
    let mut pad = 0u8;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--count" => count = val()?.parse().map_err(|_| "bad --count")?,
            "--rate" => rate = val()?.parse().map_err(|_| "bad --rate")?,
            "--pad" => pad = val()?.parse().map_err(|_| "bad --pad")?,
            other => return Err(format!("unknown option {other}")),
        }
    }
    let pad = pad.min(edgewalker_core::protocol::MAX_PING_PAD);
    let (mut settings, path) = crate::config::load()?;
    let identity = settings.identity();
    settings.save(&path)?;

    let t0 = Instant::now();
    let sent: Arc<Mutex<HashMap<u32, u32>>> = Arc::default();
    let stats: Arc<Mutex<LatencyStats>> = Arc::default();
    let (up_tx, up_rx) = std::sync::mpsc::channel();
    let (down_tx, down_rx) = std::sync::mpsc::channel();
    let lost_frames = Arc::new(Mutex::new(0u32));
    let (s2, st2, lf2) = (sent.clone(), stats.clone(), lost_frames.clone());
    let link = ble::spawn(
        ble::LinkParams {
            identity,
            trusted: settings.trusted_key(),
            heartbeat: Duration::from_secs(3600),
            motion_flush: Duration::from_millis(1),
            address: None,
        },
        move |ev| match ev {
            LinkEvent::Up { info, sas, trusted, peer, .. } => {
                let _ = up_tx.send((info, sas, trusted, peer));
            }
            LinkEvent::Msg(Msg::Pong { id, t_us }) => {
                if s2.lock().unwrap().remove(&id).is_some() {
                    st2.lock().unwrap().add_us(ble::micros_since(t0).wrapping_sub(t_us));
                }
            }
            LinkEvent::Msg(_) | LinkEvent::HidPaired(_) => {}
            LinkEvent::FramesLost(n) => *lf2.lock().unwrap() += n,
            LinkEvent::Down(e) => {
                eprintln!("link: {e}");
                let _ = down_tx.send(e);
            }
        },
    );
    eprintln!("scanning for the Edgewalker receiver...");
    let (info, sas, trusted, peer) = up_rx.recv_timeout(Duration::from_secs(60)).map_err(|_| "no connection within 60 s")?;
    eprintln!(
        "connected: addr={:012X} name={:?} max_pdu={} conn_interval={:?} ms conn_params_request={} peer={} sas={:06} trusted={}",
        info.address,
        info.name,
        info.max_pdu,
        info.conn_interval_ms,
        info.conn_params_request,
        edgewalker_core::crypto::fingerprint(&peer),
        sas,
        trusted
    );
    let interval = Duration::from_secs_f64(1.0 / rate as f64);
    let start = Instant::now();
    let mut next = Instant::now();
    for id in 1..=count {
        if down_rx.try_recv().is_ok() {
            return Err("link dropped during benchmark".into());
        }
        sent.lock().unwrap().insert(id, 0);
        link.out.send(Msg::Ping { id, t_us: ble::micros_since(t0), pad }).map_err(|_| "link thread gone")?;
        next += interval;
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    let send_secs = start.elapsed().as_secs_f64();
    std::thread::sleep(Duration::from_secs(2));
    let outstanding = sent.lock().unwrap().len();
    let s = stats.lock().unwrap().summary().ok_or("no pongs received")?;
    let frame_bytes = 10 + pad as usize + edgewalker_core::crypto::FRAME_OVERHEAD;
    println!("frames sent: {count} in {send_secs:.2} s ({:.1}/s), frame size {frame_bytes} B, offered {:.1} kB/s", count as f64 / send_secs, count as f64 * frame_bytes as f64 / send_secs / 1000.0);
    println!("pongs: {} received, {} missing ({:.2}% loss), receiver-reported lost frames: {}", s.n, outstanding, outstanding as f64 * 100.0 / count as f64, lost_frames.lock().unwrap());
    println!(
        "RTT ms: min {:.2} p50 {:.2} p95 {:.2} p99 {:.2} max {:.2} mean {:.2} jitter(sd) {:.2}",
        s.min_ms, s.p50_ms, s.p95_ms, s.p99_ms, s.max_ms, s.mean_ms, s.stddev_ms
    );
    link.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}
