// 屏幕录制引擎：
// 1) 内置原生引擎（单 EXE 零依赖）：DXGI Desktop Duplication + D3D11 VideoProcessor(BGRA->NV12/缩放)
//    + Media Foundation H.264 硬件加速编码 + WASAPI 内录/麦克风 AAC 混音，支持 2K 60Hz；
//    若驱动不支持 GPU VideoProcessor/D3D 编码，自动降级为 CPU 缓冲 + Media Foundation 编码。
// 2) 外部文件引擎：调用用户指定或自动探测的 ffmpeg.exe（支持自定义编码/参数）。

use crate::config::Config;
use std::io::Write;
use std::mem::{size_of, ManuallyDrop};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_RESOURCE_MISC_GDI_COMPATIBLE, D3D11_SDK_VERSION, D3D11_TEX2D_VPIV,
    D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource, IDXGISurface1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncH264VProfile_High, IMF2DBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType,
    IMFSample, IMFSinkWriter, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFSTARTUP_NOSOCKET, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_YUV_MATRIX,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_D3D_MANAGER, MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MF_VIDEO_TRANSFER_MATRIX_BT709: u32 = 1;
const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
    windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_PCM: windows::core::GUID =
    windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

#[derive(Clone, Copy, Debug)]
pub struct RecRegion {
    pub vx: i32,
    pub vy: i32,
    pub vw: i32,
    pub vh: i32,
}

#[derive(Clone, Debug)]
pub struct RecStatus {
    pub active: bool,
    pub paused: bool,
    pub elapsed_ms: u64,
    pub frames_written: u64,
    pub actual_fps: f32,
    pub out_w: u32,
    pub out_h: u32,
    pub target_fps: u32,
    pub engine_label: String,
    pub supports_pause: bool,
    pub output_path: PathBuf,
    pub error: Option<String>,
}

pub struct RecShared {
    stop: AtomicBool,
    paused: AtomicBool,
    status: Mutex<RecStatus>,
}

pub struct RecHandle {
    shared: Arc<RecShared>,
    join: Option<JoinHandle<Result<PathBuf, String>>>,
}

impl RecHandle {
    pub fn toggle_pause(&self) -> bool {
        let prev = self.shared.paused.load(Ordering::SeqCst);
        let next = !prev;
        self.shared.paused.store(next, Ordering::SeqCst);
        if let Ok(mut st) = self.shared.status.lock() {
            st.paused = next;
        }
        next
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> RecStatus {
        self.shared.status.lock().unwrap().clone()
    }

    pub fn request_stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }

    pub fn stop_and_wait(mut self) -> Result<PathBuf, String> {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            j.join().unwrap_or_else(|_| Err("录屏线程异常退出".to_string()))
        } else {
            Err("录屏句柄已关闭".to_string())
        }
    }
}

/// 根据配置与选区尺寸计算 H.264 偶数对齐输出尺寸
pub fn compute_output_size(crop_w: u32, crop_h: u32, scale_mode: &str) -> (u32, u32) {
    let cw = (crop_w & !1).max(16);
    let ch = (crop_h & !1).max(16);
    let (max_w, max_h) = match scale_mode {
        "1080p" => (1920u32, 1080u32),
        "720p" => (1280u32, 720u32),
        _ => return (cw, ch),
    };
    if cw <= max_w && ch <= max_h {
        return (cw, ch);
    }
    let scale = (max_w as f64 / cw as f64).min(max_h as f64 / ch as f64);
    let ow = ((cw as f64 * scale).round() as u32 & !1).max(16);
    let oh = ((ch as f64 * scale).round() as u32 & !1).max(16);
    (ow, oh)
}

/// 解析外部 ffmpeg.exe 路径：配置路径 -> rr.exe 同目录 -> 系统 PATH
pub fn resolve_external_ffmpeg(configured: &str) -> Option<PathBuf> {
    let trimmed = configured.trim().trim_matches('"');
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Some(p);
        }
        return None;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("ffmpeg.exe");
            if local.is_file() {
                return Some(local);
            }
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join("ffmpeg.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn generate_output_path(dir: &Path) -> PathBuf {
    unsafe {
        let mut st: winapi::um::minwinbase::SYSTEMTIME = std::mem::zeroed();
        winapi::um::sysinfoapi::GetLocalTime(&mut st);
        let base = format!(
            "RR_{:04}{:02}{:02}_{:02}{:02}{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        );
        let mut candidate = dir.join(format!("{base}.mp4"));
        let mut idx = 1u32;
        while candidate.exists() {
            candidate = dir.join(format!("{base}_{idx}.mp4"));
            idx += 1;
        }
        candidate
    }
}

pub fn start_recording(
    cfg: &Config,
    region: RecRegion,
    on_finish: Option<Box<dyn FnOnce(Result<PathBuf, String>) + Send>>,
) -> Result<RecHandle, String> {
    let crop_w = ((region.vw.max(16)) as u32) & !1;
    let crop_h = ((region.vh.max(16)) as u32) & !1;
    let (out_w, out_h) = compute_output_size(crop_w, crop_h, &cfg.rec_scale);
    let target_fps = cfg.rec_fps.clamp(15, 120);

    let out_dir = cfg.effective_rec_dir();
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("创建录屏目录失败 ({})：{e}", out_dir.display()))?;
    let out_path = generate_output_path(&out_dir);

    let use_external = cfg.rec_engine.eq_ignore_ascii_case("external");
    let ffmpeg_exe = if use_external {
        Some(resolve_external_ffmpeg(&cfg.rec_external_path).ok_or_else(|| {
            if cfg.rec_external_path.trim().is_empty() {
                "未找到 ffmpeg.exe（请将 ffmpeg.exe 放在 rr.exe 同目录/PATH，或在录屏设置中选择路径，或切回内置引擎）".to_string()
            } else {
                format!("指定的外部程序不存在：{}", cfg.rec_external_path)
            }
        })?)
    } else {
        None
    };

    let norm_region = RecRegion {
        vx: region.vx,
        vy: region.vy,
        vw: crop_w as i32,
        vh: crop_h as i32,
    };

    let shared = Arc::new(RecShared {
        stop: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        status: Mutex::new(RecStatus {
            active: true,
            paused: false,
            elapsed_ms: 0,
            frames_written: 0,
            actual_fps: 0.0,
            out_w,
            out_h,
            target_fps,
            engine_label: if use_external {
                "外部 FFmpeg".to_string()
            } else {
                "内置硬件".to_string()
            },
            supports_pause: !use_external,
            output_path: out_path.clone(),
            error: None,
        }),
    });

    let cfg_cloned = cfg.clone();
    let sh = shared.clone();
    let out_path_thread = out_path.clone();

    let join = thread::Builder::new()
        .name("rr-recorder".to_string())
        .spawn(move || {
            let res = if let Some(ff) = ffmpeg_exe {
                run_external_ffmpeg(&cfg_cloned, &ff, norm_region, out_w, out_h, &out_path_thread, &sh)
            } else {
                run_builtin_recorder(&cfg_cloned, norm_region, out_w, out_h, &out_path_thread, &sh)
            };

            if let Ok(mut st) = sh.status.lock() {
                st.active = false;
                if let Err(ref e) = res {
                    st.error = Some(e.clone());
                }
            }
            if let Some(cb) = on_finish {
                cb(res.clone());
            }
            res
        })
        .map_err(|e| format!("启动录屏线程失败：{e}"))?;

    Ok(RecHandle {
        shared,
        join: Some(join),
    })
}

struct ComGuard;
impl ComGuard {
    fn init() -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        ComGuard
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

struct MfGuard;
impl MfGuard {
    fn init() -> Result<Self, String> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
            .map_err(|e| format!("初始化 Media Foundation 失败：{e}"))?;
        Ok(MfGuard)
    }
}
impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn find_dxgi_output_for_region(
    region: RecRegion,
) -> Result<(IDXGIAdapter1, IDXGIOutput1, DXGI_OUTPUT_DESC), String> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1 失败：{e}"))?;
    let cx = region.vx + region.vw / 2;
    let cy = region.vy + region.vh / 2;

    let mut fallback: Option<(IDXGIAdapter1, IDXGIOutput1, DXGI_OUTPUT_DESC)> = None;
    let mut best_area: i64 = -1;
    let mut best_overlap: Option<(IDXGIAdapter1, IDXGIOutput1, DXGI_OUTPUT_DESC)> = None;

    let mut ai = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(ai) } {
        ai += 1;
        let mut oi = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(oi) } {
            oi += 1;
            let Ok(desc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let Ok(out1) = output.cast::<IDXGIOutput1>() else {
                continue;
            };
            let rc = desc.DesktopCoordinates;
            if fallback.is_none() {
                fallback = Some((adapter.clone(), out1.clone(), desc));
            }
            if cx >= rc.left && cx < rc.right && cy >= rc.top && cy < rc.bottom {
                return Ok((adapter, out1, desc));
            }
            let ix0 = region.vx.max(rc.left);
            let iy0 = region.vy.max(rc.top);
            let ix1 = (region.vx + region.vw).min(rc.right);
            let iy1 = (region.vy + region.vh).min(rc.bottom);
            if ix1 > ix0 && iy1 > iy0 {
                let area = (ix1 - ix0) as i64 * (iy1 - iy0) as i64;
                if area > best_area {
                    best_area = area;
                    best_overlap = Some((adapter.clone(), out1, desc));
                }
            }
        }
    }

    best_overlap
        .or(fallback)
        .ok_or_else(|| "未找到可用的桌面显示输出".to_string())
}

fn create_d3d11_device_for_adapter(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let try_create = |flags: D3D11_CREATE_DEVICE_FLAG| -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
        }
        Ok((dev.unwrap(), ctx.unwrap()))
    };

    let (dev, ctx) = try_create(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
        .or_else(|_| try_create(D3D11_CREATE_DEVICE_BGRA_SUPPORT))
        .map_err(|e| format!("D3D11CreateDevice 失败：{e}"))?;

    if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    Ok((dev, ctx))
}

fn create_h264_output_type(
    out_w: u32,
    out_h: u32,
    fps: u32,
    bitrate: u32,
    with_profile: bool,
) -> Result<IMFMediaType, String> {
    unsafe {
        let mt = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("MF_MT_MAJOR_TYPE: {e}"))?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| format!("MF_MT_SUBTYPE H264: {e}"))?;
        mt.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
            .map_err(|e| format!("MF_MT_AVG_BITRATE: {e}"))?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("MF_MT_INTERLACE_MODE: {e}"))?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(out_w, out_h))
            .map_err(|e| format!("MF_MT_FRAME_SIZE: {e}"))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
            .map_err(|e| format!("MF_MT_FRAME_RATE: {e}"))?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| format!("MF_MT_PIXEL_ASPECT_RATIO: {e}"))?;
        if with_profile {
            let _ = mt.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32);
        }
        Ok(mt)
    }
}

fn create_video_input_type(
    subtype: &windows::core::GUID,
    out_w: u32,
    out_h: u32,
    fps: u32,
    stride: Option<u32>,
) -> Result<IMFMediaType, String> {
    unsafe {
        let mt = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("MF_MT_MAJOR_TYPE: {e}"))?;
        mt.SetGUID(&MF_MT_SUBTYPE, subtype)
            .map_err(|e| format!("MF_MT_SUBTYPE: {e}"))?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("MF_MT_INTERLACE_MODE: {e}"))?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(out_w, out_h))
            .map_err(|e| format!("MF_MT_FRAME_SIZE: {e}"))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
            .map_err(|e| format!("MF_MT_FRAME_RATE: {e}"))?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| format!("MF_MT_PIXEL_ASPECT_RATIO: {e}"))?;
        if *subtype == MFVideoFormat_NV12 {
            let _ = mt.SetUINT32(&MF_MT_YUV_MATRIX, MF_VIDEO_TRANSFER_MATRIX_BT709);
        }
        if let Some(s) = stride {
            let _ = mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, s);
        }
        Ok(mt)
    }
}

fn add_aac_audio_stream(writer: &IMFSinkWriter) -> Option<u32> {
    unsafe {
        let out_mt = MFCreateMediaType().ok()?;
        out_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
        out_mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).ok()?;
        out_mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).ok()?;
        out_mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).ok()?;
        out_mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).ok()?;
        out_mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24000).ok()?; // 192 kbps
        let stream_idx = writer.AddStream(&out_mt).ok()?;

        let in_mt = MFCreateMediaType().ok()?;
        in_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
        in_mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).ok()?;
        in_mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).ok()?;
        in_mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).ok()?;
        in_mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).ok()?;
        in_mt.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).ok()?;
        in_mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48000 * 4).ok()?;
        writer.SetInputMediaType(stream_idx, &in_mt, None).ok()?;
        Some(stream_idx)
    }
}

fn draw_cursor_onto_hdc(hdc: windows::Win32::Graphics::Gdi::HDC, crop_vx: i32, crop_vy: i32) {
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0 && !ci.hCursor.is_invalid() {
            let mut ii: ICONINFO = std::mem::zeroed();
            if GetIconInfo(ci.hCursor.into(), &mut ii).is_ok() {
                let x = ci.ptScreenPos.x - crop_vx - ii.xHotspot as i32;
                let y = ci.ptScreenPos.y - crop_vy - ii.yHotspot as i32;
                let _ = DrawIconEx(hdc, x, y, ci.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
                if !ii.hbmMask.is_invalid() {
                    let _ = DeleteObject(ii.hbmMask.into());
                }
                if !ii.hbmColor.is_invalid() {
                    let _ = DeleteObject(ii.hbmColor.into());
                }
            }
        }
    }
}

struct SyncSinkWriter(Mutex<IMFSinkWriter>);
unsafe impl Send for SyncSinkWriter {}
unsafe impl Sync for SyncSinkWriter {}

fn setup_gpu_writer(
    device: &ID3D11Device,
    out_url: &HSTRING,
    out_w: u32,
    out_h: u32,
    fps: u32,
    bitrate: u32,
    want_audio: bool,
) -> Result<(IMFSinkWriter, u32, Option<u32>, IMFDXGIDeviceManager), String> {
    unsafe {
        let mut reset_token = 0u32;
        let mut dev_mgr_opt: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut reset_token, &mut dev_mgr_opt)
            .map_err(|e| format!("MFCreateDXGIDeviceManager: {e}"))?;
        let dev_mgr = dev_mgr_opt.unwrap();
        dev_mgr
            .ResetDevice(device, reset_token)
            .map_err(|e| format!("ResetDevice: {e}"))?;

        let mut attrs_opt = None;
        MFCreateAttributes(&mut attrs_opt, 2).map_err(|e| format!("MFCreateAttributes: {e}"))?;
        let attrs = attrs_opt.unwrap();
        attrs
            .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &dev_mgr)
            .map_err(|e| format!("SetUnknown D3D_MANAGER: {e}"))?;
        attrs
            .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
            .map_err(|e| format!("ENABLE_HARDWARE_TRANSFORMS: {e}"))?;

        let writer = MFCreateSinkWriterFromURL(PCWSTR(out_url.as_ptr()), None, &attrs)
            .map_err(|e| format!("MFCreateSinkWriterFromURL(GPU): {e}"))?;

        let out_mt = create_h264_output_type(out_w, out_h, fps, bitrate, true)?;
        let video_idx = writer
            .AddStream(&out_mt)
            .map_err(|e| format!("AddStream H264: {e}"))?;

        let in_mt = create_video_input_type(&MFVideoFormat_NV12, out_w, out_h, fps, None)?;
        writer
            .SetInputMediaType(video_idx, &in_mt, None)
            .map_err(|e| format!("SetInputMediaType NV12: {e}"))?;

        let audio_idx = if want_audio {
            add_aac_audio_stream(&writer)
        } else {
            None
        };

        writer
            .BeginWriting()
            .map_err(|e| format!("BeginWriting(GPU): {e}"))?;

        Ok((writer, video_idx, audio_idx, dev_mgr))
    }
}

fn setup_cpu_writer(
    out_url: &HSTRING,
    out_w: u32,
    out_h: u32,
    fps: u32,
    bitrate: u32,
    want_audio: bool,
) -> Result<(IMFSinkWriter, u32, Option<u32>), String> {
    unsafe {
        let mut attrs_opt = None;
        MFCreateAttributes(&mut attrs_opt, 1).map_err(|e| format!("MFCreateAttributes: {e}"))?;
        let attrs = attrs_opt.unwrap();
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

        let writer = MFCreateSinkWriterFromURL(PCWSTR(out_url.as_ptr()), None, &attrs)
            .map_err(|e| format!("MFCreateSinkWriterFromURL(CPU): {e}"))?;

        let out_mt = create_h264_output_type(out_w, out_h, fps, bitrate, false)?;
        let video_idx = writer
            .AddStream(&out_mt)
            .map_err(|e| format!("AddStream H264(CPU): {e}"))?;

        let stride = out_w * 4;
        let in_mt = create_video_input_type(&MFVideoFormat_RGB32, out_w, out_h, fps, Some(stride))?;
        writer
            .SetInputMediaType(video_idx, &in_mt, None)
            .map_err(|e| format!("SetInputMediaType RGB32: {e}"))?;

        let audio_idx = if want_audio {
            add_aac_audio_stream(&writer)
        } else {
            None
        };

        writer
            .BeginWriting()
            .map_err(|e| format!("BeginWriting(CPU): {e}"))?;

        Ok((writer, video_idx, audio_idx))
    }
}

struct GpuPipeline {
    _device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    video_ctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    latest_desktop: ID3D11Texture2D,
    canvas_tex: ID3D11Texture2D,
    canvas_surface: IDXGISurface1,
    canvas_view: ID3D11VideoProcessorInputView,
    nv12_pool: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    pool_idx: usize,
    mon_w: u32,
    mon_h: u32,
    rel_x: u32,
    rel_y: u32,
    crop_w: u32,
    crop_h: u32,
}

impl GpuPipeline {
    fn new(
        device: ID3D11Device,
        ctx: ID3D11DeviceContext,
        mon_w: u32,
        mon_h: u32,
        rel_x: u32,
        rel_y: u32,
        crop_w: u32,
        crop_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
    ) -> Result<Self, String> {
        unsafe {
            let video_dev: ID3D11VideoDevice = device
                .cast()
                .map_err(|e| format!("无 ID3D11VideoDevice：{e}"))?;
            let video_ctx: ID3D11VideoContext = ctx
                .cast()
                .map_err(|e| format!("无 ID3D11VideoContext：{e}"))?;

            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: fps,
                    Denominator: 1,
                },
                InputWidth: crop_w,
                InputHeight: crop_h,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: fps,
                    Denominator: 1,
                },
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let vp_enum: ID3D11VideoProcessorEnumerator = video_dev
                .CreateVideoProcessorEnumerator(&content_desc)
                .map_err(|e| format!("CreateVideoProcessorEnumerator: {e}"))?;
            let vp: ID3D11VideoProcessor = video_dev
                .CreateVideoProcessor(&vp_enum, 0)
                .map_err(|e| format!("CreateVideoProcessor: {e}"))?;

            let src_rc = RECT {
                left: 0,
                top: 0,
                right: crop_w as i32,
                bottom: crop_h as i32,
            };
            let dst_rc = RECT {
                left: 0,
                top: 0,
                right: out_w as i32,
                bottom: out_h as i32,
            };
            video_ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src_rc));
            video_ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst_rc));
            video_ctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&dst_rc));

            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 }; // Full RGB 0..255
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4), // BT.709, Studio 16..235
            };
            video_ctx.VideoProcessorSetStreamColorSpace(&vp, 0, &in_cs);
            video_ctx.VideoProcessorSetOutputColorSpace(&vp, &out_cs);

            let latest_desc = D3D11_TEXTURE2D_DESC {
                Width: mon_w,
                Height: mon_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut latest_opt = None;
            device
                .CreateTexture2D(&latest_desc, None, Some(&mut latest_opt))
                .map_err(|e| format!("CreateTexture2D latest_desktop: {e}"))?;
            let latest_desktop = latest_opt.unwrap();

            let canvas_desc = D3D11_TEXTURE2D_DESC {
                Width: crop_w,
                Height: crop_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32,
            };
            let mut canvas_opt = None;
            device
                .CreateTexture2D(&canvas_desc, None, Some(&mut canvas_opt))
                .map_err(|e| format!("CreateTexture2D canvas: {e}"))?;
            let canvas_tex = canvas_opt.unwrap();
            let canvas_surface: IDXGISurface1 = canvas_tex
                .cast()
                .map_err(|e| format!("canvas IDXGISurface1: {e}"))?;

            let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut canvas_view_opt = None;
            video_dev
                .CreateVideoProcessorInputView(&canvas_tex, &vp_enum, &iv_desc, Some(&mut canvas_view_opt))
                .map_err(|e| format!("CreateVideoProcessorInputView: {e}"))?;
            let canvas_view = canvas_view_opt.unwrap();

            let nv12_desc = D3D11_TEXTURE2D_DESC {
                Width: out_w,
                Height: out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut nv12_pool = Vec::with_capacity(6);
            for _ in 0..6 {
                let mut t_opt = None;
                device
                    .CreateTexture2D(&nv12_desc, None, Some(&mut t_opt))
                    .map_err(|e| format!("CreateTexture2D NV12: {e}"))?;
                let tex = t_opt.unwrap();
                let mut ov_opt = None;
                video_dev
                    .CreateVideoProcessorOutputView(&tex, &vp_enum, &ov_desc, Some(&mut ov_opt))
                    .map_err(|e| format!("CreateVideoProcessorOutputView NV12: {e}"))?;
                nv12_pool.push((tex, ov_opt.unwrap()));
            }

            Ok(Self {
                _device: device,
                ctx,
                video_ctx,
                vp,
                latest_desktop,
                canvas_tex,
                canvas_surface,
                canvas_view,
                nv12_pool,
                pool_idx: 0,
                mon_w,
                mon_h,
                rel_x,
                rel_y,
                crop_w,
                crop_h,
            })
        }
    }

    fn process_frame(
        &mut self,
        draw_cursor: bool,
        crop_vx: i32,
        crop_vy: i32,
        pts_100ns: i64,
        dur_100ns: i64,
    ) -> Result<IMFSample, String> {
        unsafe {
            let box_src = D3D11_BOX {
                left: self.rel_x,
                top: self.rel_y,
                front: 0,
                right: (self.rel_x + self.crop_w).min(self.mon_w),
                bottom: (self.rel_y + self.crop_h).min(self.mon_h),
                back: 1,
            };
            self.ctx.CopySubresourceRegion(
                &self.canvas_tex,
                0,
                0,
                0,
                0,
                &self.latest_desktop,
                0,
                Some(&box_src),
            );

            if draw_cursor {
                if let Ok(hdc) = self.canvas_surface.GetDC(false) {
                    draw_cursor_onto_hdc(hdc, crop_vx, crop_vy);
                    let _ = self.canvas_surface.ReleaseDC(None);
                }
            }

            let idx = self.pool_idx;
            self.pool_idx = (self.pool_idx + 1) % self.nv12_pool.len();
            let (ref nv12_tex, ref nv12_ov) = self.nv12_pool[idx];

            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.canvas_view.clone())),
                ..Default::default()
            };
            let blt_res = self
                .video_ctx
                .VideoProcessorBlt(&self.vp, nv12_ov, 0, &[stream.clone()]);
            // 释放我们克隆进 ManuallyDrop 的引用计数，避免泄漏
            let _ = ManuallyDrop::take(&mut stream.pInputSurface);
            blt_res.map_err(|e| format!("VideoProcessorBlt: {e}"))?;

            let buf: IMFMediaBuffer =
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12_tex, 0, false)
                    .map_err(|e| format!("MFCreateDXGISurfaceBuffer: {e}"))?;
            if let Ok(b2d) = buf.cast::<IMF2DBuffer>() {
                if let Ok(len) = b2d.GetContiguousLength() {
                    let _ = buf.SetCurrentLength(len);
                }
            }
            let sample: IMFSample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
            sample
                .AddBuffer(&buf)
                .map_err(|e| format!("AddBuffer: {e}"))?;
            sample
                .SetSampleTime(pts_100ns)
                .map_err(|e| format!("SetSampleTime: {e}"))?;
            sample
                .SetSampleDuration(dur_100ns)
                .map_err(|e| format!("SetSampleDuration: {e}"))?;
            Ok(sample)
        }
    }
}

/// 尝试从 DXGI Desktop Duplication 拉取最新桌面帧（超时 0ms 不阻塞帧率节拍）。
/// 返回 Ok(true) 表示屏幕有更新并已拷入 latest_desktop，Ok(false) 表示画面无变化或暂不可用，Err 表示需要重建 duplication。
fn try_acquire_desktop_frame(
    dupl: &IDXGIOutputDuplication,
    ctx: &ID3D11DeviceContext,
    latest_desktop: &ID3D11Texture2D,
) -> Result<bool, ()> {
    unsafe {
        let mut info: DXGI_OUTDUPL_FRAME_INFO = std::mem::zeroed();
        let mut res_opt: Option<IDXGIResource> = None;
        match dupl.AcquireNextFrame(0, &mut info, &mut res_opt) {
            Ok(()) => {
                let updated = if info.LastPresentTime != 0 {
                    if let Some(res) = res_opt {
                        if let Ok(tex) = res.cast::<ID3D11Texture2D>() {
                            ctx.CopyResource(latest_desktop, &tex);
                        }
                    }
                    true
                } else {
                    false
                };
                let _ = dupl.ReleaseFrame();
                Ok(updated)
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(false),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(()),
            Err(_) => Err(()),
        }
    }
}

/// WASAPI 音频捕获（系统内录或麦克风），自动转换/重采样为 48kHz 立体声 f32
struct WasapiSource {
    _client: IAudioClient,
    cap: IAudioCaptureClient,
    src_rate: u32,
    src_channels: u16,
    is_float: bool,
    bits_per_sample: u16,
    pending_frames: Vec<[f32; 2]>,
    resample_pos: f64,
}

impl WasapiSource {
    fn open(loopback: bool) -> Result<Self, String> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
            let flow = if loopback { eRender } else { eCapture };
            let device = enumerator
                .GetDefaultAudioEndpoint(flow, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient: {e}"))?;

            let wfx_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("GetMixFormat: {e}"))?;
            let wfx = *wfx_ptr;
            let mut is_float = wfx.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG;
            if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
                let ext = *(wfx_ptr as *const WAVEFORMATEXTENSIBLE);
                let sub = std::ptr::read_unaligned(std::ptr::addr_of!(ext.SubFormat));
                if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    is_float = true;
                } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
                    is_float = false;
                }
            } else if wfx.wFormatTag == WAVE_FORMAT_PCM_TAG {
                is_float = false;
            }
            let src_rate = wfx.nSamplesPerSec.max(8000);
            let src_channels = wfx.nChannels.max(1);
            let bits_per_sample = wfx.wBitsPerSample;

            let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
            // 100ms buffer in 100ns units = 1_000_000
            let init_res = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                1_000_000,
                0,
                wfx_ptr,
                None,
            );
            CoTaskMemFree(Some(wfx_ptr as *const _));
            init_res.map_err(|e| format!("IAudioClient::Initialize: {e}"))?;

            let cap: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("GetService IAudioCaptureClient: {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start: {e}"))?;

            Ok(Self {
                _client: client,
                cap,
                src_rate,
                src_channels,
                is_float,
                bits_per_sample,
                pending_frames: Vec::new(),
                resample_pos: 0.0,
            })
        }
    }

    /// 排空当前捕获包，如果处于暂停则直接丢弃
    fn drain(&mut self, discard: bool) {
        unsafe {
            loop {
                let Ok(pkt_frames) = self.cap.GetNextPacketSize() else {
                    break;
                };
                if pkt_frames == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if self
                    .cap
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if !discard && num_frames > 0 && !data_ptr.is_null() {
                    let silent = (flags & 0x2) != 0; // AUDCLNT_BUFFERFLAGS_SILENT
                    let ch = self.src_channels as usize;
                    if silent {
                        self.pending_frames
                            .extend(std::iter::repeat([0.0f32, 0.0]).take(num_frames as usize));
                    } else if self.is_float && self.bits_per_sample == 32 {
                        let slice = std::slice::from_raw_parts(
                            data_ptr as *const f32,
                            num_frames as usize * ch,
                        );
                        for f in 0..num_frames as usize {
                            let l = slice[f * ch];
                            let r = if ch > 1 { slice[f * ch + 1] } else { l };
                            self.pending_frames.push([l, r]);
                        }
                    } else if !self.is_float && self.bits_per_sample == 16 {
                        let slice = std::slice::from_raw_parts(
                            data_ptr as *const i16,
                            num_frames as usize * ch,
                        );
                        for f in 0..num_frames as usize {
                            let l = slice[f * ch] as f32 / 32768.0;
                            let r = if ch > 1 { slice[f * ch + 1] as f32 / 32768.0 } else { l };
                            self.pending_frames.push([l, r]);
                        }
                    }
                }
                let _ = self.cap.ReleaseBuffer(num_frames);
            }
            if discard {
                self.pending_frames.clear();
                self.resample_pos = 0.0;
            }
        }
    }

    /// 取出一批重采样为 48kHz 的样本（最多 out.len()），若暂缺用静音补齐（适配 loopback 无声时段）
    fn pull_48k_into(&mut self, out: &mut [[f32; 2]]) -> usize {
        if self.src_rate == 48000 {
            let take = out.len().min(self.pending_frames.len());
            for i in 0..take {
                out[i] = self.pending_frames[i];
            }
            self.pending_frames.drain(..take);
            for slot in &mut out[take..] {
                *slot = [0.0, 0.0];
            }
            return take;
        }
        let step = self.src_rate as f64 / 48000.0;
        let mut produced = 0usize;
        while produced < out.len() {
            let i0 = self.resample_pos.floor() as usize;
            let i1 = i0 + 1;
            if i1 >= self.pending_frames.len() {
                break;
            }
            let frac = (self.resample_pos - i0 as f64) as f32;
            let a = self.pending_frames[i0];
            let b = self.pending_frames[i1];
            out[produced] = [
                a[0] + (b[0] - a[0]) * frac,
                a[1] + (b[1] - a[1]) * frac,
            ];
            self.resample_pos += step;
            produced += 1;
        }
        let consumed = (self.resample_pos.floor() as usize).min(self.pending_frames.len());
        if consumed > 0 {
            self.pending_frames.drain(..consumed);
            self.resample_pos -= consumed as f64;
        }
        for slot in &mut out[produced..] {
            *slot = [0.0, 0.0];
        }
        produced
    }
}

fn spawn_audio_thread(
    audio_mode: String,
    audio_stream_idx: u32,
    writer: Arc<SyncSinkWriter>,
    shared: Arc<RecShared>,
    start_instant: Instant,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("rr-rec-audio".to_string())
        .spawn(move || {
            let _com = ComGuard::init();
            let want_sys = audio_mode == "system" || audio_mode == "both";
            let want_mic = audio_mode == "mic" || audio_mode == "both";
            let mut sys_src = if want_sys { WasapiSource::open(true).ok() } else { None };
            let mut mic_src = if want_mic { WasapiSource::open(false).ok() } else { None };
            if sys_src.is_none() && mic_src.is_none() {
                return;
            }

            let mut total_samples_written: u64 = 0;
            let mut paused_total = Duration::ZERO;
            let mut pause_started: Option<Instant> = None;

            let mut sys_buf = vec![[0.0f32, 0.0]; 960];
            let mut mic_buf = vec![[0.0f32, 0.0]; 960];
            let mut pcm_bytes = Vec::<u8>::with_capacity(960 * 4);

            while !shared.stop.load(Ordering::SeqCst) {
                let paused = shared.paused.load(Ordering::SeqCst);
                if let Some(ref mut s) = sys_src {
                    s.drain(paused);
                }
                if let Some(ref mut m) = mic_src {
                    m.drain(paused);
                }
                if paused {
                    if pause_started.is_none() {
                        pause_started = Some(Instant::now());
                    }
                    thread::sleep(Duration::from_millis(10));
                    continue;
                } else if let Some(ps) = pause_started.take() {
                    paused_total += ps.elapsed();
                }

                let active_ns = start_instant
                    .elapsed()
                    .saturating_sub(paused_total)
                    .as_nanos() as u64;
                let expected_samples = (active_ns * 48_000) / 1_000_000_000;
                let available_sys = sys_src
                    .as_ref()
                    .map(|s| ((s.pending_frames.len() as f64) * 48000.0 / s.src_rate as f64) as u64)
                    .unwrap_or(0);
                let available_mic = mic_src
                    .as_ref()
                    .map(|m| ((m.pending_frames.len() as f64) * 48000.0 / m.src_rate as f64) as u64)
                    .unwrap_or(0);
                let need_from_clock = expected_samples.saturating_sub(total_samples_written);
                let chunk = need_from_clock.max(available_sys).max(available_mic).min(960) as usize;

                if chunk >= 480 {
                    if let Some(ref mut s) = sys_src {
                        s.pull_48k_into(&mut sys_buf[..chunk]);
                    } else {
                        sys_buf[..chunk].fill([0.0, 0.0]);
                    }
                    if let Some(ref mut m) = mic_src {
                        m.pull_48k_into(&mut mic_buf[..chunk]);
                    } else {
                        mic_buf[..chunk].fill([0.0, 0.0]);
                    }

                    pcm_bytes.clear();
                    for i in 0..chunk {
                        let l = (sys_buf[i][0] + mic_buf[i][0]).clamp(-1.0, 1.0);
                        let r = (sys_buf[i][1] + mic_buf[i][1]).clamp(-1.0, 1.0);
                        let il = (l * 32767.0).round() as i16;
                        let ir = (r * 32767.0).round() as i16;
                        pcm_bytes.extend_from_slice(&il.to_le_bytes());
                        pcm_bytes.extend_from_slice(&ir.to_le_bytes());
                    }

                    unsafe {
                        if let Ok(buf) = MFCreateMemoryBuffer(pcm_bytes.len() as u32) {
                            let mut dst_ptr = std::ptr::null_mut();
                            if buf.Lock(&mut dst_ptr, None, None).is_ok() {
                                std::ptr::copy_nonoverlapping(
                                    pcm_bytes.as_ptr(),
                                    dst_ptr,
                                    pcm_bytes.len(),
                                );
                                let _ = buf.Unlock();
                                let _ = buf.SetCurrentLength(pcm_bytes.len() as u32);
                                if let Ok(sample) = MFCreateSample() {
                                    let _ = sample.AddBuffer(&buf);
                                    let pts = (total_samples_written * 10_000_000 / 48_000) as i64;
                                    let dur = ((chunk as u64) * 10_000_000 / 48_000) as i64;
                                    let _ = sample.SetSampleTime(pts);
                                    let _ = sample.SetSampleDuration(dur);
                                    if let Ok(w) = writer.0.lock() {
                                        let _ = w.WriteSample(audio_stream_idx, &sample);
                                    }
                                }
                            }
                        }
                    }
                    total_samples_written += chunk as u64;
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        })
        .expect("spawn audio thread")
}

/// 更新状态统计并控制精确帧间隔
fn update_status_and_wait(
    shared: &RecShared,
    frames_written: u64,
    active_elapsed: Duration,
    recent_times: &mut std::collections::VecDeque<Instant>,
    timer_handle: Option<windows::Win32::Foundation::HANDLE>,
    next_deadline: Instant,
) {
    let now = Instant::now();
    recent_times.push_back(now);
    while recent_times.len() > 60 {
        recent_times.pop_front();
    }
    let actual_fps = if recent_times.len() >= 2 {
        let span = now.duration_since(*recent_times.front().unwrap()).as_secs_f32();
        if span > 0.01 {
            (recent_times.len() - 1) as f32 / span
        } else {
            0.0
        }
    } else {
        0.0
    };
    if let Ok(mut st) = shared.status.lock() {
        st.elapsed_ms = active_elapsed.as_millis() as u64;
        st.frames_written = frames_written;
        st.actual_fps = actual_fps;
    }

    let remain = next_deadline.saturating_duration_since(now);
    if remain.is_zero() {
        return;
    }
    if let Some(th) = timer_handle {
        // 负值代表相对时间（100ns 单位）
        let due_100ns = -((remain.as_nanos() / 100).max(1) as i64);
        unsafe {
            if SetWaitableTimer(th, &due_100ns, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(th, 500);
                return;
            }
        }
    }
    thread::sleep(remain);
}

fn run_builtin_recorder(
    cfg: &Config,
    region: RecRegion,
    out_w: u32,
    out_h: u32,
    out_path: &Path,
    shared: &Arc<RecShared>,
) -> Result<PathBuf, String> {
    let _com = ComGuard::init();
    let _mf = MfGuard::init()?;

    let fps = cfg.rec_fps.clamp(15, 120);
    let bitrate = cfg.rec_bitrate_bps(out_w, out_h);
    let want_audio = cfg.rec_audio != "none";
    let out_url = HSTRING::from(out_path.to_string_lossy().as_ref());

    // 1) 优先尝试 GPU DXGI Desktop Duplication + D3D11 VideoProcessor(NV12) + MF 硬件编码
    if let Ok((adapter, output, mon_desc)) = find_dxgi_output_for_region(region) {
        let mon_rc = mon_desc.DesktopCoordinates;
        let mon_w = (mon_rc.right - mon_rc.left).max(16) as u32;
        let mon_h = (mon_rc.bottom - mon_rc.top).max(16) as u32;
        let crop_vx = region.vx.clamp(mon_rc.left, mon_rc.right - 16);
        let crop_vy = region.vy.clamp(mon_rc.top, mon_rc.bottom - 16);
        let max_cw = ((mon_rc.right - crop_vx) as u32) & !1;
        let max_ch = ((mon_rc.bottom - crop_vy) as u32) & !1;
        let crop_w = ((region.vw as u32).min(max_cw) & !1).max(16);
        let crop_h = ((region.vh as u32).min(max_ch) & !1).max(16);
        let rel_x = (crop_vx - mon_rc.left).max(0) as u32;
        let rel_y = (crop_vy - mon_rc.top).max(0) as u32;

        if let Ok((device, ctx)) = create_d3d11_device_for_adapter(&adapter) {
            let gpu_res = (|| -> Result<(), String> {
                let mut dupl = unsafe { output.DuplicateOutput(&device) }
                    .map_err(|e| format!("DuplicateOutput: {e}"))?;
                let mut pipe = GpuPipeline::new(
                    device.clone(),
                    ctx.clone(),
                    mon_w,
                    mon_h,
                    rel_x,
                    rel_y,
                    crop_w,
                    crop_h,
                    out_w,
                    out_h,
                    fps,
                )?;
                let (writer_raw, video_idx, audio_idx, _dev_mgr) =
                    setup_gpu_writer(&device, &out_url, out_w, out_h, fps, bitrate, want_audio)?;
                let writer = Arc::new(SyncSinkWriter(Mutex::new(writer_raw)));

                // 先初始化一次桌面帧（最多等待 250ms 拿首帧，避免黑屏首帧）
                unsafe {
                    let mut info: DXGI_OUTDUPL_FRAME_INFO = std::mem::zeroed();
                    let mut res_opt: Option<IDXGIResource> = None;
                    if dupl.AcquireNextFrame(250, &mut info, &mut res_opt).is_ok() {
                        if let Some(res) = res_opt {
                            if let Ok(tex) = res.cast::<ID3D11Texture2D>() {
                                ctx.CopyResource(&pipe.latest_desktop, &tex);
                            }
                        }
                        let _ = dupl.ReleaseFrame();
                    }
                }

                let start_instant = Instant::now();
                let audio_join = audio_idx.map(|aidx| {
                    spawn_audio_thread(
                        cfg.rec_audio.clone(),
                        aidx,
                        writer.clone(),
                        shared.clone(),
                        start_instant,
                    )
                });

                let timer_handle = unsafe {
                    CreateWaitableTimerExW(
                        None,
                        None,
                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                        TIMER_ALL_ACCESS.0,
                    )
                    .ok()
                };

                let frame_dur_ns = 1_000_000_000u64 / fps as u64;
                let frame_dur_100ns = (10_000_000u64 / fps as u64) as i64;
                let mut frame_idx = 0u64;
                let mut paused_total = Duration::ZERO;
                let mut pause_started: Option<Instant> = None;
                let mut recent_times = std::collections::VecDeque::with_capacity(64);
                let mut last_reinit = Instant::now() - Duration::from_secs(10);

                while !shared.stop.load(Ordering::SeqCst) {
                    if shared.paused.load(Ordering::SeqCst) {
                        if pause_started.is_none() {
                            pause_started = Some(Instant::now());
                        }
                        thread::sleep(Duration::from_millis(16));
                        continue;
                    } else if let Some(ps) = pause_started.take() {
                        paused_total += ps.elapsed();
                    }

                    if let Err(()) = try_acquire_desktop_frame(&dupl, &ctx, &pipe.latest_desktop) {
                        if last_reinit.elapsed() > Duration::from_millis(300) {
                            last_reinit = Instant::now();
                            drop(dupl);
                            match unsafe { output.DuplicateOutput(&device) } {
                                Ok(new_dupl) => dupl = new_dupl,
                                Err(_) => {
                                    // 短暂 UAC/锁屏桌面切换等待
                                    thread::sleep(Duration::from_millis(50));
                                    dupl = match unsafe { output.DuplicateOutput(&device) } {
                                        Ok(d) => d,
                                        Err(e) => return Err(format!("桌面复制中断：{e}")),
                                    };
                                }
                            }
                        }
                    }

                    let pts_100ns = (frame_idx * 10_000_000 / fps as u64) as i64;
                    let sample = pipe.process_frame(
                        cfg.rec_cursor,
                        crop_vx,
                        crop_vy,
                        pts_100ns,
                        frame_dur_100ns,
                    )?;
                    {
                        let w = writer.0.lock().unwrap();
                        unsafe { w.WriteSample(video_idx, &sample) }
                            .map_err(|e| format!("WriteSample(GPU): {e}"))?;
                    }
                    frame_idx += 1;

                    let active_elapsed = start_instant.elapsed().saturating_sub(paused_total);
                    let next_deadline =
                        start_instant + paused_total + Duration::from_nanos(frame_idx * frame_dur_ns);
                    update_status_and_wait(
                        shared,
                        frame_idx,
                        active_elapsed,
                        &mut recent_times,
                        timer_handle,
                        next_deadline,
                    );
                }

                if let Some(th) = timer_handle {
                    unsafe {
                        let _ = CloseHandle(th);
                    }
                }
                if let Some(aj) = audio_join {
                    let _ = aj.join();
                }
                let w = writer.0.lock().unwrap();
                unsafe { w.Finalize() }.map_err(|e| format!("写入 MP4 封装失败：{e}"))?;
                Ok(())
            })();

            if gpu_res.is_ok() {
                return Ok(out_path.to_path_buf());
            }
            // 若还未写出有效视频（例如驱动/VM 不支持 GPU VideoProcessor），删掉半成品，继续走 CPU 回退
            let _ = std::fs::remove_file(out_path);
            if shared.stop.load(Ordering::SeqCst) {
                return Err(gpu_res.unwrap_err());
            }
        }
    }

    // 2) CPU 兼容路径（GDI BitBlt + CPU 缩放到 MF RGB32 + H.264）
    if let Ok(mut st) = shared.status.lock() {
        st.engine_label = "内置兼容(CPU)".to_string();
    }
    run_cpu_fallback_recorder(cfg, region, out_w, out_h, out_path, shared)
}

fn downscale_bgra_bilinear(
    src: &[u8],
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    dw: usize,
    dh: usize,
) {
    if sw == dw && sh == dh {
        dst.copy_from_slice(&src[..dw * dh * 4]);
        return;
    }
    let sx_ratio = sw as f32 / dw as f32;
    let sy_ratio = sh as f32 / dh as f32;
    for y in 0..dh {
        let sy = ((y as f32 + 0.5) * sy_ratio - 0.5).clamp(0.0, (sh - 1) as f32) as usize;
        let srow = sy * sw * 4;
        let drow = y * dw * 4;
        for x in 0..dw {
            let sx = ((x as f32 + 0.5) * sx_ratio - 0.5).clamp(0.0, (sw - 1) as f32) as usize;
            let sp = srow + sx * 4;
            let dp = drow + x * 4;
            dst[dp] = src[sp];
            dst[dp + 1] = src[sp + 1];
            dst[dp + 2] = src[sp + 2];
            dst[dp + 3] = 255;
        }
    }
}

fn run_cpu_fallback_recorder(
    cfg: &Config,
    region: RecRegion,
    out_w: u32,
    out_h: u32,
    out_path: &Path,
    shared: &Arc<RecShared>,
) -> Result<PathBuf, String> {
    let fps = cfg.rec_fps.clamp(15, 120);
    let bitrate = cfg.rec_bitrate_bps(out_w, out_h);
    let want_audio = cfg.rec_audio != "none";
    let out_url = HSTRING::from(out_path.to_string_lossy().as_ref());

    let (writer_raw, video_idx, audio_idx) =
        setup_cpu_writer(&out_url, out_w, out_h, fps, bitrate, want_audio)?;
    let writer = Arc::new(SyncSinkWriter(Mutex::new(writer_raw)));

    let cw = region.vw;
    let ch = region.vh;
    let sdc = unsafe { GetDC(None) };
    let mdc = unsafe { CreateCompatibleDC(Some(sdc)) };

    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = cw;
    bmi.bmiHeader.biHeight = -ch;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let hbmp = unsafe {
        CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            .map_err(|e| format!("CreateDIBSection: {e}"))?
    };
    let old_bmp = unsafe { SelectObject(mdc, hbmp.into()) };

    let start_instant = Instant::now();
    let audio_join = audio_idx.map(|aidx| {
        spawn_audio_thread(
            cfg.rec_audio.clone(),
            aidx,
            writer.clone(),
            shared.clone(),
            start_instant,
        )
    });

    let timer_handle = unsafe {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .ok()
    };

    let frame_dur_ns = 1_000_000_000u64 / fps as u64;
    let frame_dur_100ns = (10_000_000u64 / fps as u64) as i64;
    let mut frame_idx = 0u64;
    let mut paused_total = Duration::ZERO;
    let mut pause_started: Option<Instant> = None;
    let mut recent_times = std::collections::VecDeque::with_capacity(64);
    let out_bytes_len = (out_w * out_h * 4) as usize;

    let loop_res: Result<(), String> = (|| {
        while !shared.stop.load(Ordering::SeqCst) {
            if shared.paused.load(Ordering::SeqCst) {
                if pause_started.is_none() {
                    pause_started = Some(Instant::now());
                }
                thread::sleep(Duration::from_millis(16));
                continue;
            } else if let Some(ps) = pause_started.take() {
                paused_total += ps.elapsed();
            }

            unsafe {
                let _ = BitBlt(mdc, 0, 0, cw, ch, Some(sdc), region.vx, region.vy, SRCCOPY);
                if cfg.rec_cursor {
                    draw_cursor_onto_hdc(mdc, region.vx, region.vy);
                }

                let buf = MFCreateMemoryBuffer(out_bytes_len as u32)
                    .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
                let mut dst_ptr = std::ptr::null_mut();
                buf.Lock(&mut dst_ptr, None, None)
                    .map_err(|e| format!("Lock buf: {e}"))?;
                let src_slice =
                    std::slice::from_raw_parts(bits_ptr as *const u8, (cw * ch * 4) as usize);
                let dst_slice = std::slice::from_raw_parts_mut(dst_ptr, out_bytes_len);
                downscale_bgra_bilinear(
                    src_slice,
                    cw as usize,
                    ch as usize,
                    dst_slice,
                    out_w as usize,
                    out_h as usize,
                );
                let _ = buf.Unlock();
                let _ = buf.SetCurrentLength(out_bytes_len as u32);

                let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
                sample.AddBuffer(&buf).map_err(|e| format!("AddBuffer: {e}"))?;
                let pts = (frame_idx * 10_000_000 / fps as u64) as i64;
                sample.SetSampleTime(pts).map_err(|e| format!("SetSampleTime: {e}"))?;
                sample
                    .SetSampleDuration(frame_dur_100ns)
                    .map_err(|e| format!("SetSampleDuration: {e}"))?;
                let w = writer.0.lock().unwrap();
                w.WriteSample(video_idx, &sample)
                    .map_err(|e| format!("WriteSample(CPU): {e}"))?;
            }

            frame_idx += 1;
            let active_elapsed = start_instant.elapsed().saturating_sub(paused_total);
            let next_deadline =
                start_instant + paused_total + Duration::from_nanos(frame_idx * frame_dur_ns);
            update_status_and_wait(
                shared,
                frame_idx,
                active_elapsed,
                &mut recent_times,
                timer_handle,
                next_deadline,
            );
        }
        Ok(())
    })();

    unsafe {
        if let Some(th) = timer_handle {
            let _ = CloseHandle(th);
        }
        SelectObject(mdc, old_bmp);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(mdc);
        let _ = ReleaseDC(None, sdc);
    }
    if let Some(aj) = audio_join {
        let _ = aj.join();
    }
    loop_res?;
    let w = writer.0.lock().unwrap();
    unsafe { w.Finalize() }.map_err(|e| format!("写入 MP4 封装失败：{e}"))?;
    Ok(out_path.to_path_buf())
}

fn split_shell_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in s.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn run_external_ffmpeg(
    cfg: &Config,
    ffmpeg_path: &Path,
    region: RecRegion,
    out_w: u32,
    out_h: u32,
    out_path: &Path,
    shared: &Arc<RecShared>,
) -> Result<PathBuf, String> {
    let fps = cfg.rec_fps.clamp(15, 120);
    let bitrate_k = (cfg.rec_bitrate_bps(out_w, out_h) / 1000).max(1000);
    let mut cmd = Command::new(ffmpeg_path);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    cmd.args(["-y", "-hide_banner", "-loglevel", "error"]);
    cmd.args([
        "-f",
        "gdigrab",
        "-framerate",
        &fps.to_string(),
        "-draw_mouse",
        if cfg.rec_cursor { "1" } else { "0" },
        "-offset_x",
        &region.vx.to_string(),
        "-offset_y",
        &region.vy.to_string(),
        "-video_size",
        &format!("{}x{}", region.vw, region.vh),
        "-i",
        "desktop",
    ]);

    if out_w != region.vw as u32 || out_h != region.vh as u32 {
        cmd.args(["-vf", &format!("scale={out_w}:{out_h}:flags=bilinear")]);
    }

    let extra = cfg.rec_external_args.trim();
    if !extra.is_empty() {
        cmd.args(split_shell_args(extra));
    } else {
        let preset = match cfg.rec_quality.as_str() {
            "ultra" => "faster",
            "high" => "veryfast",
            _ => "superfast",
        };
        cmd.args([
            "-c:v",
            "libx264",
            "-preset",
            preset,
            "-pix_fmt",
            "yuv420p",
            "-b:v",
            &format!("{bitrate_k}k"),
            "-maxrate",
            &format!("{}k", bitrate_k * 3 / 2),
            "-bufsize",
            &format!("{}k", bitrate_k * 2),
            "-movflags",
            "+faststart",
        ]);
    }

    cmd.arg(out_path);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动外部程序失败 ({})：{e}", ffmpeg_path.display()))?;

    let start = Instant::now();
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            if status.success() && out_path.exists() {
                return Ok(out_path.to_path_buf());
            }
            let mut err_msg = String::new();
            if let Some(mut se) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut se, &mut err_msg);
            }
            return Err(format!("外部录屏提前退出 ({status}): {}", err_msg.trim()));
        }
        if let Ok(mut st) = shared.status.lock() {
            st.elapsed_ms = start.elapsed().as_millis() as u64;
            st.actual_fps = fps as f32;
        }
        thread::sleep(Duration::from_millis(80));
    }

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"q\r\n");
        let _ = stdin.flush();
    }

    let stop_wait = Instant::now();
    while stop_wait.elapsed() < Duration::from_secs(6) {
        if let Ok(Some(status)) = child.try_wait() {
            if status.success() || out_path.metadata().map(|m| m.len() > 1024).unwrap_or(false) {
                return Ok(out_path.to_path_buf());
            }
            let mut err_msg = String::new();
            if let Some(mut se) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut se, &mut err_msg);
            }
            return Err(format!("外部录屏退出异常 ({status}): {}", err_msg.trim()));
        }
        thread::sleep(Duration::from_millis(50));
    }

    let _ = child.kill();
    let _ = child.wait();
    if out_path.metadata().map(|m| m.len() > 1024).unwrap_or(false) {
        Ok(out_path.to_path_buf())
    } else {
        Err("等待外部录屏进程结束超时".to_string())
    }
}

/// 测试用：使用 Media Foundation IMFSourceReader 检查生成的 MP4 分辨率、时长与音视频流是否存在
pub fn inspect_mp4(path: &Path) -> Result<(u32, u32, u64, bool), String> {
    let _com = ComGuard::init();
    let _mf = MfGuard::init()?;
    use windows::Win32::Media::MediaFoundation::{
        IMFSourceReader, MFCreateSourceReaderFromURL, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
    };
    use windows::Win32::System::Com::StructuredStorage::{PropVariantToUInt64, PROPVARIANT};
    let url = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let reader: IMFSourceReader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None)
            .map_err(|e| format!("MFCreateSourceReaderFromURL: {e}"))?;
        let vmt = reader
            .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
            .map_err(|e| format!("无视频流：{e}"))?;
        let size_u64 = vmt
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .map_err(|e| format!("无帧尺寸：{e}"))?;
        let w = (size_u64 >> 32) as u32;
        let h = (size_u64 & 0xFFFF_FFFF) as u32;

        let has_audio = reader
            .GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
            .is_ok();

        let mut dur_100ns = 0u64;
        let mf_pd_duration = windows::core::GUID::from_u128(0x6c990d33_bb8e_477a_8598_0d5d96fcd88a);
        if let Ok(pv) = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &mf_pd_duration) {
            let _: PROPVARIANT = pv;
            if let Ok(v) = PropVariantToUInt64(&pv) {
                dur_100ns = v;
            }
        }
        Ok((w, h, dur_100ns / 10_000, has_audio))
    }
}
