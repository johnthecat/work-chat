//! The frame benchmark, in the demo build: with WORK_CHAT_BENCH set to a
//! file, the app signs in to the demo account (with a long chat added,
//! work_chat_core::demo), runs a fixed series of scenarios, each feeding
//! the window one input per frame as a person would, writes what each
//! cost to the file as JSON, and quits. scripts/bench.sh runs it.
//!
//! The costs are GPUI's own frame trace (time in `Window::draw` and its
//! phases, and in presenting), the main thread's and the process' CPU
//! time, the GPU's share of the wall clock and private memory: readings
//! any GPUI gives, so builds on different ones compare.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use gpui::{
    App, AsyncWindowContext, Entity, Keystroke, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, Window,
    WindowId, point,
    profiler::{FrameEvent, FrameTimingCollector},
    px, size,
};
use serde_json::{Value, json};
use work_chat_core::{OwnedRoomId, settings::ThemeChoice};

use crate::views::main_view::MainView;

/// The window's size, in points: the screenshots'.
const WINDOW: (f32, f32) = (1280., 820.);

/// Where the timeline is in that window: right of the rail and the list,
/// below the header, above the composer.
const TIMELINE: (f32, f32) = (850., 420.);

/// The chat list's column, and how far down its rows go.
const LIST_X: f32 = 250.;
const LIST_ROWS: (f32, f32) = (130., 780.);

/// What the typing scenario types, a character a frame.
const TYPED: &str = "the quick brown fox jumps over the lazy dog and then it does it all over again because the \
                     benchmark wants a line long enough to wrap in the composer twice over";

/// The chats the switching scenario goes through, in order.
const ROOMS: &[&str] = &["long", "design", "engineering", "launch", "random", "dm-maya", "support", "dm-priya"];

/// Where the report goes, when this run is a benchmark.
pub fn out_file() -> Option<PathBuf> {
    std::env::var_os("WORK_CHAT_BENCH").map(PathBuf::from)
}

fn room(slug: &str) -> OwnedRoomId {
    format!("!{slug}:acme.example").try_into().expect("a valid room ID")
}

/// Run every scenario, write the report to `out`, then quit.
pub fn run(main: Entity<MainView>, out: PathBuf, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            match scenarios(&main, cx).await {
                Ok(report) => {
                    if let Err(error) = std::fs::write(&out, serde_json::to_vec_pretty(&report).unwrap_or_default()) {
                        eprintln!("bench: could not write {}: {error}", out.display());
                        std::process::exit(1);
                    }
                }
                Err(error) => {
                    eprintln!("bench failed: {error:#}");
                    std::process::exit(1);
                }
            }
            cx.update(|_, cx| cx.quit()).ok();
        })
        .detach();
}

async fn scenarios(main: &Entity<MainView>, cx: &mut AsyncWindowContext) -> anyhow::Result<Value> {
    // Every chat loaded, the long one too.
    let mut ready = false;
    for _ in 0..120 {
        ready = main.read_with(cx, |main, cx| main.demo_ready(cx));
        if ready {
            break;
        }
        wait(cx, Duration::from_millis(250)).await;
    }
    anyhow::ensure!(ready, "the demo chats did not load");
    main.update_in(cx, |main, window, cx| {
        window.resize(size(px(WINDOW.0), px(WINDOW.1)));
        crate::settings::update(cx, |settings| settings.theme = ThemeChoice::Night);
        crate::theme::apply(ThemeChoice::Night, cx);
        main.demo_reset(cx);
        cx.activate(true);
        window.activate_window();
    })?;
    // Every chat opened once, so the measured switches find their
    // timelines loaded, as a person's do after the first visit.
    for slug in ROOMS.iter().rev() {
        main.update(cx, |main, cx| main.demo_open_room(room(slug), cx));
        wait(cx, Duration::from_millis(600)).await;
    }
    main.update_in(cx, |main, window, cx| main.demo_focus_composer(window, cx))?;
    // Pictures decoded, the timeline at its end.
    wait(cx, Duration::from_secs(3)).await;

    // GPUI records its frame trace only while asked to.
    gpui::profiler::set_trace_enabled(true);
    let mut report = Vec::new();

    // A chat open, the caret blinking, nothing else.
    report.push(measure(cx, "idle", Drive::For(Duration::from_secs(5))).await?);

    // Up the long chat and back down, a trackpad's 40 points a frame.
    report.push(
        measure(
            cx,
            "scroll-timeline",
            Drive::Frames(600, &mut |ix, window, cx| {
                let dy = if ix < 300 { 40. } else { -40. };
                scroll(window, cx, TIMELINE, dy);
            }),
        )
        .await?,
    );

    // The pointer down the chat list and back up, 6 points a frame.
    let steps = ((LIST_ROWS.1 - LIST_ROWS.0) / 6.) as usize;
    report.push(
        measure(
            cx,
            "hover-list",
            Drive::Frames(steps * 2, &mut |ix, window, cx| {
                let down = if ix < steps { ix } else { steps * 2 - ix };
                let y = LIST_ROWS.0 + down as f32 * 6.;
                let event = MouseMoveEvent { position: point(px(LIST_X), px(y)), ..Default::default() };
                window.dispatch_event(PlatformInput::MouseMove(event), cx);
            }),
        )
        .await?,
    );
    // The pointer away again, off the list.
    cx.update(|window, cx| {
        let event = MouseMoveEvent { position: point(px(TIMELINE.0), px(TIMELINE.1)), ..Default::default() };
        window.dispatch_event(PlatformInput::MouseMove(event), cx);
    })?;

    // Typing into the composer, a character a frame.
    main.update_in(cx, |main, window, cx| main.demo_focus_composer(window, cx))?;
    report.push(
        measure(
            cx,
            "typing",
            Drive::Frames(TYPED.len(), &mut |ix, window, cx| {
                let key = &TYPED[ix..ix + 1];
                let key = if key == " " { "space" } else { key };
                if let Ok(keystroke) = Keystroke::parse(key) {
                    window.dispatch_keystroke(keystroke, cx);
                }
            }),
        )
        .await?,
    );
    // The draft cleared, unmeasured.
    cx.update(|window, cx| {
        for key in ["cmd-a", "backspace"] {
            if let Ok(keystroke) = Keystroke::parse(key) {
                window.dispatch_keystroke(keystroke, cx);
            }
        }
    })?;

    // Another chat every fourth frame.
    let main_for_switch = main.clone();
    report.push(
        measure(
            cx,
            "switch-chats",
            Drive::Frames(ROOMS.len() * 5 * 4, &mut |ix, _, cx| {
                if ix % 4 == 0 {
                    let slug = ROOMS[(ix / 4 + 1) % ROOMS.len()];
                    main_for_switch.update(cx, |main, cx| main.demo_open_room(room(slug), cx));
                }
            }),
        )
        .await?,
    );
    main.update(cx, |main, cx| main.demo_open_room(room("long"), cx));

    // The window narrower and wider again, every frame.
    report.push(
        measure(
            cx,
            "resize",
            Drive::Frames(240, &mut |ix, window, _| {
                let phase = (ix % 60) as f32;
                let narrower = if phase < 30. { phase } else { 60. - phase };
                window.resize(size(px(WINDOW.0 - narrower * 8.), px(WINDOW.1)));
            }),
        )
        .await?,
    );

    let memory = gpui_fps::MemoryProbe::new().and_then(|mut probe| probe.sample());
    Ok(json!({
        "engine": std::env::var("WORK_CHAT_BENCH_LABEL").unwrap_or_default(),
        "private_memory_mb": memory.map(|bytes| bytes as f64 / 1_048_576.),
        "peak_resident_mb": peak_resident().map(|bytes| bytes as f64 / 1_048_576.),
        "scenarios": report,
    }))
}

async fn wait(cx: &mut AsyncWindowContext, time: Duration) {
    cx.background_executor().timer(time).await;
}

fn scroll(window: &mut Window, cx: &mut App, (x, y): (f32, f32), dy: f32) {
    let event = ScrollEvent {
        position: point(px(x), px(y)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        ..Default::default()
    };
    window.dispatch_event(PlatformInput::Scroll(event), cx);
}

/// How a scenario drives the window: an input each frame, for so many
/// frames, or nothing for a while.
enum Drive<'a> {
    Frames(usize, &'a mut dyn FnMut(usize, &mut Window, &mut App)),
    For(Duration),
}

/// The readings at a scenario's start.
struct Start {
    window: WindowId,
    collector: FrameTimingCollector,
    at: Instant,
    main_cpu: Option<Duration>,
    process_cpu: Option<Duration>,
    gpu: Option<gpui_fps::GpuProbe>,
}

async fn measure(cx: &mut AsyncWindowContext, name: &str, drive: Drive<'_>) -> anyhow::Result<Value> {
    // Whatever the last scenario left drawn, before this one starts.
    wait(cx, Duration::from_secs(1)).await;
    let start = cx.update(|window, _| {
        let mut gpu = gpui_fps::GpuProbe::new();
        // The first reading starts the probe's interval.
        if let Some(gpu) = &mut gpu {
            gpu.sample();
        }
        Start {
            window: window.window_handle().window_id(),
            collector: FrameTimingCollector::new(),
            at: Instant::now(),
            main_cpu: thread_cpu(),
            process_cpu: process_cpu(),
            gpu,
        }
    })?;
    let inputs = match drive {
        Drive::Frames(frames, step) => {
            for ix in 0..frames {
                let (sent, next_frame) = tokio::sync::oneshot::channel();
                cx.update(|window, cx| {
                    step(ix, window, cx);
                    window.on_next_frame(move |_, _| {
                        sent.send(()).ok();
                    });
                })?;
                next_frame.await.context("the window closed")?;
            }
            frames
        }
        Drive::For(time) => {
            wait(cx, time).await;
            0
        }
    };
    let (main_cpu, process_cpu) = cx.update(|_, _| (thread_cpu(), process_cpu()))?;
    Ok(finish(name, inputs, start, main_cpu, process_cpu))
}

fn finish(
    name: &str,
    inputs: usize,
    mut start: Start,
    main_cpu: Option<Duration>,
    process_cpu: Option<Duration>,
) -> Value {
    let wall = start.at.elapsed();
    let gpu = start.gpu.as_mut().and_then(|gpu| gpu.sample());
    let (mut draws, mut presents) = (Vec::new(), Vec::new());
    let (mut layout, mut prepaint, mut paint) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    for event in start.collector.collect_unseen() {
        match event {
            FrameEvent::Draw(timing) if timing.window_id == start.window => {
                layout += timing.phases.request_layout;
                prepaint += timing.phases.prepaint;
                paint += timing.phases.paint;
                draws.push(timing.draw_duration());
            }
            FrameEvent::Present(timing) if timing.window_id == start.window => {
                presents.push(timing.present_end.duration_since(timing.present_start));
            }
            _ => {}
        }
    }
    let ms = |time: Duration| time.as_secs_f64() * 1000.;
    let since = |end: Option<Duration>, start: Option<Duration>| Some(ms(end?.checked_sub(start?)?));
    json!({
        "name": name,
        "inputs": inputs,
        "wall_ms": ms(wall),
        "draws": draws.len(),
        "draw_ms": stats(&mut draws),
        "layout_ms": ms(layout),
        "prepaint_ms": ms(prepaint),
        "paint_ms": ms(paint),
        "presents": presents.len(),
        "present_ms": stats(&mut presents),
        "main_cpu_ms": since(main_cpu, start.main_cpu),
        "process_cpu_ms": since(process_cpu, start.process_cpu),
        "gpu_percent": gpu,
    })
}

/// The total and the distribution of `times`, in milliseconds.
fn stats(times: &mut [Duration]) -> Value {
    if times.is_empty() {
        return json!({ "total": 0. });
    }
    times.sort();
    let ms = |time: Duration| time.as_secs_f64() * 1000.;
    let at = |share: f64| ms(times[((times.len() - 1) as f64 * share).round() as usize]);
    json!({
        "total": ms(times.iter().sum()),
        "mean": ms(times.iter().sum::<Duration>() / times.len() as u32),
        "p50": at(0.5),
        "p95": at(0.95),
        "p99": at(0.99),
        "max": ms(times[times.len() - 1]),
    })
}

/// CPU time the calling thread has used.
#[cfg(target_os = "macos")]
fn thread_cpu() -> Option<Duration> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is a valid timespec for the call to fill.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    (status == 0).then(|| Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
}

/// CPU time the whole process has used, user and system, every thread.
#[cfg(target_os = "macos")]
fn process_cpu() -> Option<Duration> {
    let usage = usage()?;
    let time = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    Some(time(usage.ru_utime) + time(usage.ru_stime))
}

/// The most memory the process has had resident, in bytes.
#[cfg(target_os = "macos")]
fn peak_resident() -> Option<u64> {
    // In bytes on macOS (kilobytes elsewhere).
    Some(usage()?.ru_maxrss as u64)
}

#[cfg(target_os = "macos")]
fn usage() -> Option<libc::rusage> {
    // SAFETY: all-zero is a valid rusage, for getrusage to fill.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a valid rusage for the call to fill.
    let status = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    (status == 0).then_some(usage)
}

#[cfg(not(target_os = "macos"))]
fn thread_cpu() -> Option<Duration> {
    None
}

#[cfg(not(target_os = "macos"))]
fn process_cpu() -> Option<Duration> {
    None
}

#[cfg(not(target_os = "macos"))]
fn peak_resident() -> Option<u64> {
    None
}
