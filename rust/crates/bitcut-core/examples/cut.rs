//! Desktop dev tool:  cargo run --release --example cut -- info movie.mkv
//!                    cargo run --release --example cut -- cut movie.mkv out.mkv 00:10:00 00:12:30 [before|nearest|after]
use bitcut_core::{time, Control, CutParams, Session, Snap};
use std::fs::{File, OpenOptions};
use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("usage: cut info <in> | cut cut <in> <out> <start> <end> [before|nearest|after] | cut key <in> <time>");
        std::process::exit(2);
    }
    let mut s = Session::open(File::open(&a[2]).expect("open input")).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    match a[1].as_str() {
        "info" => println!("{}", s.info().to_json()),
        "key" => {
            let t = time::parse_ms(&a[3]).unwrap();
            for m in 0..5 {
                println!("mode {m}: {:?}", s.keyframe(t, m).unwrap().map(time::format_ms));
            }
        }
        "cut" => {
            let start = time::parse_ms(&a[4]).expect("start");
            let end = time::parse_ms(&a[5]).expect("end");
            let snap = match a.get(6).map(|s| s.as_str()) {
                Some("nearest") => Snap::Nearest,
                Some("after") => Snap::After,
                _ => Snap::Before,
            };
            let mut out = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&a[3]).unwrap();
            let cancel = AtomicBool::new(false);
            let mut prog = |d: u64, t: u64| eprint!("\r{:3}%", d * 100 / t.max(1));
            let mut ctl = Control { cancel: &cancel, progress: &mut prog };
            let p = CutParams { start_ms: start, end_ms: end, snap, include_subs: true };
            match s.cut(&mut out, &p, &mut ctl) {
                Ok(r) => println!("\n{}", r.to_json()),
                Err(e) => {
                    eprintln!("\nerror: {e}");
                    std::process::exit(1)
                }
            }
        }
        _ => eprintln!("unknown command"),
    }
}
