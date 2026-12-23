//! Read-only probe: permissions, displays, observations per scope, menu
//! shortcuts, timings. Sends no input and opens nothing.
//!
//!     cargo run -p onthefly-macos --example probe [output.jpg]
//!
//! Like the real app, the main thread runs an event loop and the backend is
//! driven from another thread.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopRun();
}

#[cfg(target_os = "macos")]
fn main() {
    std::thread::spawn(|| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime");
        runtime.block_on(probe());
        std::process::exit(0);
    });
    unsafe { CFRunLoopRun() };
}

#[cfg(target_os = "macos")]
async fn probe() {
    use onthefly_macos::MacBackend;
    use onthefly_types::{Action, Backend, ElementScope, ObserveOptions, PointerMode};
    use std::time::Instant;

    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/private/tmp/claude-501/s/255251580946/scratchpad/macos-probe.jpg".into());
    let backend = MacBackend::new().expect("backend");
    let perms = backend.permissions();
    println!("permissions: screen_recording={} accessibility={}", perms.screen_recording, perms.accessibility);

    let t = Instant::now();
    let displays = backend.displays();
    println!("displays ({:.2} ms):", t.elapsed().as_secs_f64() * 1000.0);
    for d in &displays {
        println!(
            "  {} {:?} primary={} observation={}x{} bounds=({:.0}, {:.0}, {:.0}x{:.0}) scale={}",
            d.index, d.name, d.primary, d.width, d.height, d.bounds.x, d.bounds.y, d.bounds.width, d.bounds.height, d.scale
        );
    }
    let t = Instant::now();
    let source = backend.input_source();
    println!("input source ({:.2} ms): {source:?}", t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now();
    let again = backend.input_source().is_some();
    println!("input source again (cached layout): {again} in {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);

    let run = |label: String, opts: ObserveOptions| {
        let backend = &backend;
        async move {
            let t = Instant::now();
            let result = backend.observe(&opts).await;
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            match &result {
                Ok(o) => println!(
                    "{label}: {ms:.1} ms, display {} {}x{}, app={:?}, window={:?}, elements={}, cursor=({:.0}, {:.0}), screenshot={}",
                    o.display,
                    o.width,
                    o.height,
                    o.app,
                    o.window_title,
                    o.elements.len(),
                    o.cursor.x,
                    o.cursor.y,
                    o.screenshot.as_ref().map_or("none".to_string(), |s| format!(
                        "{}x{} {} base64 bytes",
                        s.width,
                        s.height,
                        s.data_base64.len()
                    )),
                ),
                Err(e) => println!("{label}: {ms:.1} ms, error: {e:?}"),
            }
            result.ok()
        }
    };
    let opts = |screenshot: bool, elements: bool, scope: ElementScope, display: Option<u32>| ObserveOptions {
        screenshot,
        elements,
        max_elements: 150,
        display,
        repeat: false,
        scope,
    };

    run("observe (nothing)".into(), opts(false, false, ElementScope::Window, None)).await;
    for d in &displays {
        run(format!("observe (nothing, display {})", d.index), opts(false, false, ElementScope::Window, Some(d.index)))
            .await;
    }
    run("observe (nothing, display 99)".into(), opts(false, false, ElementScope::Window, Some(99))).await;
    run("observe (screenshot, cold)".into(), opts(true, false, ElementScope::Window, None)).await;
    let shot = run("observe (screenshot, warm)".into(), opts(true, false, ElementScope::Window, None)).await;
    for scope in [ElementScope::MenuBar, ElementScope::System, ElementScope::Window] {
        let o = run(format!("observe (elements, scope {scope:?})"), opts(false, true, scope, None)).await;
        if let Some(o) = o {
            let mut roles = std::collections::BTreeMap::new();
            for e in &o.elements {
                *roles.entry(e.role.as_str()).or_insert(0usize) += 1;
            }
            println!("  roles: {roles:?}");
            for e in o.elements.iter().take(6) {
                println!(
                    "  {} {} {:?} at ({:.0}, {:.0}, {:.0}x{:.0})",
                    e.id,
                    e.role,
                    e.label.chars().take(40).collect::<String>(),
                    e.frame.x,
                    e.frame.y,
                    e.frame.width,
                    e.frame.height
                );
            }
        }
    }
    let full = run("observe (both)".into(), ObserveOptions::default()).await;

    if let Some(s) = shot.as_ref().or(full.as_ref()).and_then(|o| o.screenshot.as_ref()) {
        let bytes = decode(&s.data_base64);
        println!("jpeg: {} bytes, starts with {:02x?}", bytes.len(), &bytes[..3.min(bytes.len())]);
        match std::fs::write(&out, &bytes) {
            Ok(()) => println!("saved {out}"),
            Err(e) => println!("could not save {out}: {e}"),
        }
    }

    let t = Instant::now();
    let front = backend.frontmost().await;
    println!("frontmost: {front:?} in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now();
    let focused = backend.focused_element().await;
    println!(
        "focused_element: {:?} in {:.1} ms",
        focused.map(|e| (e.role, e.label.chars().take(40).collect::<String>(), e.frame, e.value.is_some())),
        t.elapsed().as_secs_f64() * 1000.0
    );
    let t = Instant::now();
    let shortcuts = backend.menu_shortcuts().await;
    println!("menu_shortcuts: {} in {:.1} ms", shortcuts.len(), t.elapsed().as_secs_f64() * 1000.0);
    for s in shortcuts.iter().take(15) {
        println!("  {:<22} {}", s.keys, s.action);
    }
    if let Some(o) = &full {
        let kept = o.elements.first().is_none_or(|e| backend.element(&e.id).is_some());
        println!("element ids from the last observe still valid after those calls: {kept}");
    }

    // Mode switching alone touches nothing on screen.
    backend.set_pointer_mode(PointerMode::Ghost);
    backend.set_pointer_mode(PointerMode::Real);

    let t = Instant::now();
    let waited = backend.perform(&Action::Wait { ms: 50 }).await;
    println!("wait: {:?} in {:.1} ms", waited.map(|o| o.message), t.elapsed().as_secs_f64() * 1000.0);

    // Install and remove the listen-only tap. Counts events, sends none.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = seen.clone();
    let t = Instant::now();
    let started = backend.watch_user_input(Some(Box::new(move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
    })));
    println!("watch start: {started:?} in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    if started.is_ok() {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let t = Instant::now();
        let stopped = backend.watch_user_input(None);
        println!(
            "watch stop: {stopped:?} in {:.1} ms, {} callbacks in 1.5 s",
            t.elapsed().as_secs_f64() * 1000.0,
            seen.load(Ordering::Relaxed)
        );
    }
    backend.release_all();
}

#[cfg(target_os = "macos")]
fn decode(b64: &str) -> Vec<u8> {
    let val = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a') as u32 + 26,
            b'0'..=b'9' => (c - b'0') as u32 + 52,
            b'+' => 62,
            _ => 63,
        }
    };
    let mut out = Vec::with_capacity(b64.len() / 4 * 3);
    for chunk in b64.as_bytes().chunks(4) {
        let pad = chunk.iter().filter(|c| **c == b'=').count();
        let n = chunk.iter().fold(0u32, |acc, c| acc << 6 | if *c == b'=' { 0 } else { val(*c) });
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad.min(2)]);
    }
    out
}
