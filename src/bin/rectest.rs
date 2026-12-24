use rr::{capture, config, recorder};
use std::time::Duration;

fn main() {
    unsafe { winapi::um::winuser::SetProcessDPIAware() };
    let mut secs = 3u64;
    let mut mode = "builtin".to_string();
    let mut audio = "system".to_string();
    let mut scale = "native".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--secs" => secs = args.next().and_then(|s| s.parse().ok()).unwrap_or(3),
            "--engine" => mode = args.next().unwrap_or_else(|| "builtin".to_string()),
            "--audio" => audio = args.next().unwrap_or_else(|| "system".to_string()),
            "--scale" => scale = args.next().unwrap_or_else(|| "native".to_string()),
            _ => {}
        }
    }

    let vr = capture::virtual_screen_rect();
    let mut cfg = config::Config::default();
    cfg.rec_engine = mode;
    cfg.rec_audio = audio;
    cfg.rec_scale = scale;
    cfg.rec_fps = 60;
    cfg.rec_quality = "high".to_string();
    let tmp_dir = std::env::temp_dir().join("rr_rectest");
    cfg.rec_dir = tmp_dir.to_string_lossy().to_string();

    let region = recorder::RecRegion {
        vx: vr.left,
        vy: vr.top,
        vw: vr.right - vr.left,
        vh: vr.bottom - vr.top,
    };
    println!(
        "Starting {} test: region={}x{} @ {}fps, scale={}, audio={}",
        cfg.rec_engine, region.vw, region.vh, cfg.rec_fps, cfg.rec_scale, cfg.rec_audio
    );

    let handle = recorder::start_recording(&cfg, region, None).expect("start_recording failed");
    for i in 0..(secs * 2) {
        std::thread::sleep(Duration::from_millis(500));
        let st = handle.status();
        println!(
            "  [{:.1}s] engine={} frames={} fps={:.1} out={}x{}",
            (i + 1) as f32 * 0.5,
            st.engine_label,
            st.frames_written,
            st.actual_fps,
            st.out_w,
            st.out_h
        );
    }
    let final_st = handle.status();
    let path = handle.stop_and_wait().expect("stop_and_wait failed");
    let meta = std::fs::metadata(&path).expect("output missing");
    let (mw, mh, dur_ms, has_audio) = recorder::inspect_mp4(&path).expect("inspect_mp4 failed");
    println!(
        "Finished: {} ({} bytes), frames={}, probed={}x{}, dur={}ms, has_audio={}",
        path.display(),
        meta.len(),
        final_st.frames_written,
        mw,
        mh,
        dur_ms,
        has_audio
    );
}
