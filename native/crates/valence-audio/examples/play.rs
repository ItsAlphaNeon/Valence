//! Manual check: `cargo run -p valence-audio --example play -- <file>... [--seconds N]`
//! Lists output devices, plays the files as a queue on the default device and prints the
//! position clock. Set VALENCE_MUTE=1 to render silence.

use std::time::{Duration, Instant};

use valence_audio::{Player, PlayerConfig, PlayerEvent, QueueItem};
use valence_core::model::TrackRow;

fn main() {
    let mut files = Vec::new();
    let mut seconds = 5.0f64;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--seconds" {
            seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(seconds);
        } else {
            files.push(a);
        }
    }
    for d in valence_audio::list_output_devices() {
        println!("device {:?}: {}", d.device_id, d.label);
    }
    let player = Player::new(PlayerConfig { restore: false, ..PlayerConfig::default() });
    let s = player.state();
    println!("output rate {} Hz, error {:?}, mute {}", s.sample_rate, s.error, std::env::var("VALENCE_MUTE").unwrap_or_default());
    let items: Vec<QueueItem> = files
        .iter()
        .enumerate()
        .map(|(i, f)| QueueItem::new(TrackRow { id: i as i64 + 1, title: f.clone(), ..Default::default() }, f))
        .collect();
    let rx = player.subscribe();
    player.play_queue(items, 0, None);
    let t0 = Instant::now();
    let mut last = Instant::now();
    while t0.elapsed() < Duration::from_secs_f64(seconds) {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                PlayerEvent::TrackChanged(t) => println!("track: {:?}", t.map(|t| t.path.clone())),
                PlayerEvent::Error { message, .. } => println!("error: {message}"),
                PlayerEvent::Ended => println!("ended"),
                _ => {}
            }
        }
        if last.elapsed() >= Duration::from_millis(500) {
            last = Instant::now();
            let s = player.state();
            println!(
                "{:6.2}s wall  pos {:6} ms  clock {:6} ms  playing {} buffering {}",
                t0.elapsed().as_secs_f64(),
                s.position_ms,
                player.position_ms(),
                s.playing,
                s.buffering
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    player.shutdown();
}
