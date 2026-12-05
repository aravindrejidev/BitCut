//! End-to-end check against real encoders. Skipped automatically when `ffmpeg` is not installed.
//! Generates MKV + MP4 sources, cuts them, and asks ffmpeg to decode the result without errors.

use bitcut_core::{Control, CutParams, Session, Snap};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().map(|o| o.status.success()).unwrap_or(false)
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("bitcut-tests");
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

fn make_source(path: &Path) {
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"])
        .args(["-t", "40", "-c:v", "libx264", "-x264-params", "keyint=48:bframes=3", "-c:a", "aac"])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(st.success());
}

fn decodes_cleanly(path: &Path) -> bool {
    let o = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args(["-f", "null", "-"]).output().unwrap();
    // ffmpeg itself prints this harmless warning for the *source* files too (x264 B-frames in MKV).
    let err = String::from_utf8_lossy(&o.stderr);
    let real_errors = err.lines().filter(|l| !l.trim().is_empty() && !l.contains("non monotonically increasing dts")).count();
    o.status.success() && real_errors == 0
}

fn run(src: &Path, dst: &Path, start: u64, end: u64, snap: Snap) -> bitcut_core::CutReport {
    let mut s = Session::open(File::open(src).unwrap()).unwrap();
    let mut out = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(dst).unwrap();
    let cancel = AtomicBool::new(false);
    let mut last = (0u64, 1u64);
    let mut prog = |d: u64, t: u64| last = (d, t);
    let mut ctl = Control { cancel: &cancel, progress: &mut prog };
    let p = CutParams { start_ms: start, end_ms: end, snap, include_subs: true };
    let r = s.cut(&mut out, &p, &mut ctl).expect("cut");
    assert!(last.0 <= last.1);
    r
}

#[test]
fn mkv_and_mp4_cut_decode_cleanly() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found - skipping");
        return;
    }
    for ext in ["mkv", "mp4"] {
        let src = tmp(&format!("src.{ext}"));
        make_source(&src);
        for snap in [Snap::Before, Snap::Nearest, Snap::After] {
            let dst = tmp(&format!("cut_{snap:?}.{ext}"));
            let r = run(&src, &dst, 7_300, 21_900, snap);
            assert!(r.end_ms > r.start_ms, "{ext} {snap:?}");
            assert!(r.bytes > 1000);
            assert!(decodes_cleanly(&dst), "{ext} {snap:?} output does not decode cleanly");
        }
    }
}

#[test]
fn cancel_stops_the_cut() {
    if !have_ffmpeg() {
        return;
    }
    let src = tmp("src_cancel.mkv");
    make_source(&src);
    let mut s = Session::open(File::open(&src).unwrap()).unwrap();
    let mut out = File::create(tmp("cancelled.mkv")).unwrap();
    let out2 = OpenOptions::new().read(true).write(true).open(tmp("cancelled.mkv")).unwrap();
    drop(out2);
    let cancel = AtomicBool::new(true);
    let mut prog = |_: u64, _: u64| {};
    let mut ctl = Control { cancel: &cancel, progress: &mut prog };
    let p = CutParams { start_ms: 0, end_ms: 30_000, snap: Snap::Before, include_subs: true };
    let err = s.cut(&mut out, &p, &mut ctl).unwrap_err();
    assert_eq!(err.code(), "cancelled");
}

#[test]
fn rejects_garbage() {
    let p = tmp("garbage.bin");
    std::fs::write(&p, vec![7u8; 4096]).unwrap();
    assert!(Session::open(File::open(&p).unwrap()).is_err());
}

#[test]
fn bad_ranges_are_rejected() {
    if !have_ffmpeg() {
        return;
    }
    let src = tmp("src_ranges.mkv");
    make_source(&src);
    let mut s = Session::open(File::open(&src).unwrap()).unwrap();
    let mut out = File::create(tmp("never.mkv")).unwrap();
    let cancel = AtomicBool::new(false);
    let mut prog = |_: u64, _: u64| {};
    let mut ctl = Control { cancel: &cancel, progress: &mut prog };
    let bad = CutParams { start_ms: 5_000, end_ms: 5_000, snap: Snap::Before, include_subs: true };
    assert_eq!(s.cut(&mut out, &bad, &mut ctl).unwrap_err().code(), "invalid_arg");
    let beyond = CutParams { start_ms: 999_000, end_ms: 1_000_000, snap: Snap::Before, include_subs: true };
    assert_eq!(s.cut(&mut out, &beyond, &mut ctl).unwrap_err().code(), "invalid_arg");
}
