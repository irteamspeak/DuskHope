//! Two real clients talk to each other over a real connection, however bad it is, and tell what they heard. Run by
//! `bench/line.sh`, on both ends of the connection at the same time.

use super::*;

/// What they say is a melody that never repeats, with a note of so many ms. Whoever hears it knows what it should be,
/// so sound that was only made up to fill a gap does not count.
const NOTE_MS: u64 = 100;
const NOTES: u64 = 8;

fn note(at_ms: u64) -> u64 {
    (at_ms / NOTE_MS).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 61
}

fn hz(note: u64) -> f32 {
    350.0 + 100.0 * note as f32
}

/// The note in a frame, if there is any.
fn heard_note(frame: &[f32]) -> Option<u64> {
    let loud = |n: u64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, s) in frame.iter().step_by(2).enumerate() {
            let (sin, cos) = (i as f32 / 48_000.0 * hz(n) * std::f32::consts::TAU).sin_cos();
            (re, im) = (re + s * cos, im + s * sin);
        }
        re * re + im * im
    };
    (rms(frame) > 0.003).then(|| (0..NOTES).max_by(|a, b| loud(*a).total_cmp(&loud(*b))))?
}

/// Frames are recorded at the full 20 ms of the clock, and played 10 ms after that, so that runs can be compared.
fn wait_for(phase: u64) {
    thread::sleep(Duration::from_millis((20 + phase - now_ms() % 20) % 20));
}

/// How late it was, in ms, and how much of it was right, in percent.
fn compare(heard: &[(u64, Option<u64>)]) -> (u64, usize) {
    let right = |late: u64| heard.iter().filter(|(at, n)| *n == Some(note(at - late))).count() * 100 / heard.len().max(1);
    let best = (0..8000).step_by(10).max_by_key(|late| (right(*late), *late)).unwrap_or(0);
    (best, right(best))
}

fn now_ms() -> u64 {
    now_us() / 1000
}

#[test]
#[ignore = "needs a server, see bench/line.sh"]
fn over_a_line() {
    let var = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into());
    let (name, secs, lines) = (var("LINE_NAME", "a"), var("LINE_SECS", "30").parse::<u64>().unwrap(), var("LINE_CHAT", "0").parse::<usize>().unwrap());
    // What `link.rs` makes of the connection.
    if std::env::var("LINE_LOG").is_ok() {
        let _ = tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).with_ansi(false).try_init();
    }
    let started = Instant::now();
    let c = loop {
        match Client::connect(&var("LINE_SERVER", "127.0.0.1:47000"), &name, "line", None, || {}) {
            Ok(c) => break c,
            Err(e) if started.elapsed() > Duration::from_secs(60) => panic!("{e:#}"),
            Err(e) => println!("{name}: not in after {:.1?}: {e:#}", started.elapsed()),
        }
    };
    println!("{name}: in after {:.2?}", started.elapsed());
    c.set_audio(AudioSettings { echo: false, noise: false, ..Default::default() });
    c.set_mode(MicMode::Open);
    for i in 0..lines {
        c.send_chat(format!("{i}: something that somebody said about the game that we play tonight, and {}", i * 7919));
        thread::sleep(Duration::from_millis(120)); // faster is not allowed
    }

    let mic = c.shared.mic.lock().clone().expect("a microphone");
    let sh = c.shared.clone();
    thread::spawn(move || {
        wait_for(0);
        let (mut next, mut at) = (Instant::now(), 0f32);
        while !sh.stop.load(Ordering::Relaxed) {
            let step = hz(note(now_ms())) / 48_000.0 * std::f32::consts::TAU;
            let frame = (0..FRAME_SAMPLES).map(|_| {
                at = (at + step) % std::f32::consts::TAU;
                0.2 * at.sin()
            });
            let _ = mic.try_send(frame.collect());
            next += FRAME;
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });

    let net = |what: &str| std::fs::read_to_string(format!("/sys/class/net/eth0/statistics/{what}_bytes")).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    // Behind the name of the program, which may hold spaces: user and system time.
    let used = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        stat.rsplit(')').next().unwrap_or("").split(' ').skip(12).take(2).filter_map(|t| t.parse::<u64>().ok()).sum::<u64>()
    };
    wait_for(10);
    let (mut out, mut next, begin) = ([0f32; FRAME_SAMPLES * 2], Instant::now(), Instant::now());
    let (mut heard, mut history, mut warm) = (Vec::new(), None, None);
    while begin.elapsed() < Duration::from_secs(secs) {
        c.mixer.lock().mix_frame(&mut out);
        heard.push((now_ms(), heard_note(&out)));
        for e in c.poll_events() {
            match e {
                Event::History { lines, .. } => history = history.or(Some((started.elapsed(), lines.len()))),
                Event::Lines { lines, .. } => history = history.or(Some((started.elapsed(), lines.len()))),
                Event::Reconnected | Event::Disconnected(_) => println!("{name}: {e:?} after {:.1?}", started.elapsed()),
                _ => {}
            }
        }
        if warm.is_none() && begin.elapsed() > Duration::from_secs(secs / 2) {
            warm = Some((Instant::now(), net("rx"), net("tx"), used()));
        }
        next += FRAME;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }

    let first = heard.iter().position(|(_, n)| n.is_some());
    let parts: Vec<_> = heard.chunks(250).map(compare).collect();
    println!("{name}: first voice {:?} ms after joining", first.map(|f| f * 20));
    println!("{name}: ms late and % right, 5 s each: {parts:?}");
    if let Some((time, lines)) = history {
        println!("{name}: {lines} messages after {time:.1?}");
    }
    if let Some((since, rx, tx, cpu)) = warm {
        let secs = since.elapsed().as_secs_f64();
        let kbit = |now: u64, then: u64| (now - then) as f64 * 8.0 / 1000.0 / secs;
        println!(
            "RESULT {name}: {} ms late, {} % right, {:.1} kbit/s in, {:.1} out, CPU {:.2} %",
            parts[parts.len() * 3 / 4].0,
            parts[parts.len() / 2..].iter().map(|p| p.1).sum::<usize>() / (parts.len() - parts.len() / 2),
            kbit(net("rx"), rx),
            kbit(net("tx"), tx),
            (used() - cpu) as f64 / secs // hundredths of a second
        );
    }
}
