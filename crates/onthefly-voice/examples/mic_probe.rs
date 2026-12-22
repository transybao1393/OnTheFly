//! Diagnostic: open the default microphone for two seconds and print what it
//! delivers (counts and levels only; the audio is thrown away).
//!
//!     cargo run -p onthefly-voice --example mic_probe

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn main() {
    let host = cpal::default_host();
    let device = host.default_input_device().expect("no default input device");
    println!("device: {:?}", device.description().map(|d| d.to_string()));
    let supported = device.default_input_config().expect("no default input config");
    println!("default config: {supported:?}");
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();

    let callbacks = Arc::new(AtomicUsize::new(0));
    let samples = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicU32::new(0));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let began = Instant::now();

    let (c, s, p, e) = (callbacks.clone(), samples.clone(), peak.clone(), errors.clone());
    assert_eq!(format, cpal::SampleFormat::F32, "probe only handles f32; got {format}");
    let stream = device
        .build_input_stream(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                c.fetch_add(1, Ordering::Relaxed);
                s.fetch_add(data.len(), Ordering::Relaxed);
                let loudest = data.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                p.fetch_max((loudest * 1_000_000.0) as u32, Ordering::Relaxed);
            },
            move |error: cpal::Error| {
                e.lock().unwrap().push(format!("+{} ms {:?}: {error}", began.elapsed().as_millis(), error.kind()));
            },
            None,
        )
        .expect("build_input_stream failed");
    println!("built after {} ms", began.elapsed().as_millis());
    stream.play().expect("play failed");
    println!("play returned after {} ms", began.elapsed().as_millis());
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(500));
        println!(
            "+{} ms: {} callbacks, {} samples, loudest {:.4}",
            began.elapsed().as_millis(),
            callbacks.load(Ordering::Relaxed),
            samples.load(Ordering::Relaxed),
            peak.load(Ordering::Relaxed) as f32 / 1_000_000.0
        );
    }
    drop(stream);
    println!("errors reported by the stream: {:#?}", errors.lock().unwrap());
}
