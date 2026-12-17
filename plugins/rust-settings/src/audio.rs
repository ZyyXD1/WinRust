//! Sound (Core Audio): volume and mute of the default playback device or microphone, the list of devices with choosing the
//! default one, and the volume of every app that plays sound. Every call asks for the default device again, so a device change
//! in Windows is followed. All calls come from the UI thread, which initializes COM in `init`.
#![allow(non_snake_case)] // the method names of the COM interface below
use std::{ffi::c_void, fmt, ptr::null};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::{
            AUDCLNT_SHAREMODE_EXCLUSIVE, DEVICE_STATE_ACTIVE, EDataFlow, Endpoints::IAudioEndpointVolume, IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume,
            MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia, eRender,
        },
        System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ},
    },
    core::{GUID, HRESULT, Interface, PCWSTR},
};

pub fn init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// What a volume slider controls.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src {
    Out,
    Mic,
    /// One app's sessions on the default playback device (pid 0: system sounds).
    App(u32),
}

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
}

fn default_device(mic: bool) -> Option<IMMDevice> {
    unsafe { enumerator()?.GetDefaultAudioEndpoint(if mic { eCapture } else { eRender }, eConsole).ok() }
}

fn endpoint(mic: bool) -> Option<IAudioEndpointVolume> {
    unsafe { default_device(mic)?.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() }
}

// ---- devices ----

pub struct Dev {
    pub id: String,
    pub name: String,
    pub default: bool,
}

fn dev_id(d: &IMMDevice) -> Option<String> {
    unsafe { d.GetId().ok().and_then(|p| p.to_string().ok()) }
}

fn dev_name(d: &IMMDevice) -> String {
    unsafe {
        let name = d.OpenPropertyStore(STGM_READ).ok().and_then(|s| s.GetValue(&PKEY_Device_FriendlyName).ok()).map(|v| v.to_string()).filter(|s| !s.is_empty());
        name.unwrap_or_else(|| dev_id(d).unwrap_or_default())
    }
}

/// The active playback (or recording) devices; the one Windows uses by default is flagged.
pub fn devices(mic: bool) -> Vec<Dev> {
    let Some(e) = enumerator() else { return vec![] };
    let flow: EDataFlow = if mic { eCapture } else { eRender };
    let cur = unsafe { e.GetDefaultAudioEndpoint(flow, eConsole).ok() }.and_then(|d| dev_id(&d));
    let Ok(col) = (unsafe { e.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }) else { return vec![] };
    (0..unsafe { col.GetCount() }.unwrap_or(0)).filter_map(|i| unsafe { col.Item(i).ok() }).filter_map(|d| dev_id(&d).map(|id| Dev { default: Some(&id) == cur.as_ref(), name: dev_name(&d), id })).collect()
}

/// The default device's name ("—" without one).
pub fn default_name(mic: bool) -> String {
    default_device(mic).map_or("—".into(), |d| dev_name(&d))
}

// The system's own switch of the default device. It has no documented API: this is the COM class Windows' sound panel and every
// third-party switcher use (PolicyConfigClient); only the one method SetDefaultEndpoint is called, the rest are placeholders
// that keep the vtable in place.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: windows::core::IUnknown {
    fn GetMixFormat(&self, dev: PCWSTR, fmt: *mut *mut c_void) -> HRESULT;
    fn GetDeviceFormat(&self, dev: PCWSTR, default: i32, fmt: *mut *mut c_void) -> HRESULT;
    fn ResetDeviceFormat(&self, dev: PCWSTR) -> HRESULT;
    fn SetDeviceFormat(&self, dev: PCWSTR, a: *mut c_void, b: *mut c_void) -> HRESULT;
    fn GetProcessingPeriod(&self, dev: PCWSTR, default: i32, a: *mut i64, b: *mut i64) -> HRESULT;
    fn SetProcessingPeriod(&self, dev: PCWSTR, a: *mut i64) -> HRESULT;
    fn GetShareMode(&self, dev: PCWSTR, m: *mut c_void) -> HRESULT;
    fn SetShareMode(&self, dev: PCWSTR, m: *mut c_void) -> HRESULT;
    fn GetPropertyValue(&self, dev: PCWSTR, fx: i32, key: *const c_void, v: *mut c_void) -> HRESULT;
    fn SetPropertyValue(&self, dev: PCWSTR, fx: i32, key: *const c_void, v: *mut c_void) -> HRESULT;
    fn SetDefaultEndpoint(&self, dev: PCWSTR, role: i32) -> HRESULT;
    fn SetEndpointVisibility(&self, dev: PCWSTR, visible: i32) -> HRESULT;
}

const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Makes `id` (from `devices`) the default for every role (apps, media, calls).
pub fn set_default(id: &str) -> bool {
    unsafe {
        let Ok(pc) = CoCreateInstance::<_, IPolicyConfig>(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) else { return false };
        let w: Vec<u16> = id.encode_utf16().chain([0]).collect();
        [eConsole, eMultimedia, eCommunications].iter().all(|r| pc.SetDefaultEndpoint(PCWSTR(w.as_ptr()), r.0).is_ok())
    }
}

// ---- sample rate and bit depth ----
// The current format is read and written through the same IPolicyConfig as the default device. Supported choices are probed
// in exclusive mode, as the Windows sound panel does.

/// One playback format: sample bit depth and sample rate.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Fmt {
    pub bits: u16,
    pub hz: u32,
}

impl fmt::Display for Fmt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bit, {} Hz", self.bits, self.hz)
    }
}

const BITS: [u16; 3] = [16, 24, 32];
const RATES: [u32; 7] = [44100, 48000, 88200, 96000, 176400, 192000, 384000];

#[repr(C, packed(1))]
struct WaveFmt {
    tag: u16,
    channels: u16,
    hz: u32,
    avg_bytes: u32,
    align: u16,
    container: u16,
    cb_size: u16,
    valid: u16,
    mask: u32,
    sub: GUID,
}
const _: () = assert!(std::mem::size_of::<WaveFmt>() == 40);

const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

fn wave(container: u16, valid: u16, hz: u32, channels: u16, mask: u32, float: bool) -> WaveFmt {
    let align = channels * container / 8;
    WaveFmt {
        tag: WAVE_FORMAT_EXTENSIBLE,
        channels,
        hz,
        avg_bytes: hz * align as u32,
        align,
        container,
        cb_size: 22,
        valid,
        mask,
        sub: if float { KSDATAFORMAT_SUBTYPE_IEEE_FLOAT } else { KSDATAFORMAT_SUBTYPE_PCM },
    }
}

fn variants(f: Fmt, channels: u16, mask: u32) -> Vec<WaveFmt> {
    match f.bits {
        24 => vec![wave(24, 24, f.hz, channels, mask, false), wave(32, 24, f.hz, channels, mask, false)],
        32 => vec![wave(32, 32, f.hz, channels, mask, false), wave(32, 32, f.hz, channels, mask, true)],
        b => vec![wave(b, b, f.hz, channels, mask, false)],
    }
}

fn policy() -> Option<IPolicyConfig> {
    unsafe { CoCreateInstance::<_, IPolicyConfig>(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL).ok() }
}

fn render_id() -> Option<Vec<u16>> {
    Some(dev_id(&default_device(false)?)?.encode_utf16().chain([0]).collect())
}

fn device_format(pc: &IPolicyConfig, id: &[u16]) -> Option<(Fmt, u16, u32)> {
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        if pc.GetDeviceFormat(PCWSTR(id.as_ptr()), 0, &mut p).is_err() || p.is_null() {
            return None;
        }
        let b = p as *const u8;
        let tag = b.cast::<u16>().read_unaligned();
        let channels = b.add(2).cast::<u16>().read_unaligned();
        let hz = b.add(4).cast::<u32>().read_unaligned();
        let container = b.add(14).cast::<u16>().read_unaligned();
        let cb = b.add(16).cast::<u16>().read_unaligned();
        let extensible = tag == WAVE_FORMAT_EXTENSIBLE && cb >= 22;
        let valid = if extensible { b.add(18).cast::<u16>().read_unaligned() } else { 0 };
        let mask = if extensible { b.add(20).cast::<u32>().read_unaligned() } else { 0 };
        CoTaskMemFree(Some(p as *const c_void));
        let bits = if valid != 0 { valid } else { container };
        let mask = if mask != 0 { mask } else { [0, 4, 3][(channels as usize).min(2)] };
        Some((Fmt { bits, hz }, channels, mask))
    }
}

pub fn formats() -> Vec<Fmt> {
    let (Some(pc), Some(id), Some(dev)) = (policy(), render_id(), default_device(false)) else { return vec![] };
    let Some((cur, channels, mask)) = device_format(&pc, &id) else { return vec![] };
    let mut all: Vec<Fmt> = BITS.iter().flat_map(|&bits| RATES.iter().map(move |&hz| Fmt { bits, hz })).collect();
    if let Ok(client) = unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
        let ok: Vec<Fmt> = all
            .iter()
            .copied()
            .filter(|&f| variants(f, channels, mask).iter().any(|w| unsafe {
                client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, (w as *const WaveFmt).cast(), None).0 == 0
            }))
            .collect();
        if !ok.is_empty() {
            all = ok;
        }
    }
    if !all.contains(&cur) {
        all.push(cur);
    }
    all.sort();
    all
}

pub fn current_format() -> Option<Fmt> {
    device_format(&policy()?, &render_id()?).map(|f| f.0)
}

pub fn format_text() -> String {
    current_format().map_or("\u{2014}".into(), |f| f.to_string())
}

pub fn set_format(f: Fmt) -> bool {
    let (Some(pc), Some(id)) = (policy(), render_id()) else { return false };
    let Some((_, channels, mask)) = device_format(&pc, &id) else { return false };
    variants(f, channels, mask).into_iter().any(|mut w| {
        let mut mix = wave(32, 32, f.hz, channels, mask, true);
        unsafe {
            pc.SetDeviceFormat(PCWSTR(id.as_ptr()), (&mut w as *mut WaveFmt).cast(), (&mut mix as *mut WaveFmt).cast()).is_ok()
        }
    })
}

// ---- apps ----

fn sessions() -> Vec<IAudioSessionControl2> {
    unsafe {
        let Some(m) = default_device(false).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()) else { return vec![] };
        let Ok(list) = m.GetSessionEnumerator() else { return vec![] };
        (0..list.GetCount().unwrap_or(0)).filter_map(|i| list.GetSession(i).ok()).filter_map(|s| s.cast::<IAudioSessionControl2>().ok()).collect()
    }
}

/// "chrome.exe" -> "chrome": the name of a process from its image path.
fn proc_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 520];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        let path = String::from_utf16_lossy(&buf[..n as usize]);
        ok.then(|| path.rsplit('\\').next().unwrap_or(&path).trim_end_matches(".exe").to_string())
    }
}

/// The apps with an audio session on the default playback device: (pid, name), one entry per process, by name.
pub fn apps() -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = vec![];
    for s in sessions() {
        let pid = unsafe { s.GetProcessId() }.unwrap_or(0);
        let system = unsafe { s.IsSystemSoundsSession() }.0 == 0; // S_OK: it is the system sounds session
        let pid = if system { 0 } else { pid };
        if out.iter().any(|o| o.0 == pid) {
            continue;
        }
        let name = if pid == 0 { t!("Системные звуки", "System sounds", ja: "システム サウンド", pt: "Sons do sistema", zh: "系统声音").to_string() } else { proc_name(pid).unwrap_or_else(|| format!("PID {pid}")) };
        out.push((pid, name));
    }
    out.sort_by_key(|a| a.1.to_lowercase());
    out
}

fn app_volumes(pid: u32) -> Vec<ISimpleAudioVolume> {
    sessions()
        .into_iter()
        .filter(|s| {
            let sys = unsafe { s.IsSystemSoundsSession() }.0 == 0;
            if pid == 0 { sys } else { !sys && unsafe { s.GetProcessId() }.ok() == Some(pid) }
        })
        .filter_map(|s| s.cast::<ISimpleAudioVolume>().ok())
        .collect()
}

// ---- volume and mute ----

/// 0.0..=1.0; None when there is no such device (or app).
pub fn volume(src: Src) -> Option<f32> {
    unsafe {
        match src {
            Src::Out | Src::Mic => endpoint(src == Src::Mic)?.GetMasterVolumeLevelScalar().ok(),
            Src::App(pid) => app_volumes(pid).first()?.GetMasterVolume().ok(),
        }
    }
}

pub fn set_volume(src: Src, v: f32) {
    let v = v.clamp(0.0, 1.0);
    unsafe {
        match src {
            Src::Out | Src::Mic => {
                if let Some(e) = endpoint(src == Src::Mic) {
                    let _ = e.SetMasterVolumeLevelScalar(v, null());
                }
            }
            Src::App(pid) => app_volumes(pid).iter().for_each(|a| drop(a.SetMasterVolume(v, null()))),
        }
    }
}

pub fn muted(mic: bool) -> Option<bool> {
    unsafe { Some(endpoint(mic)?.GetMute().ok()?.as_bool()) }
}

pub fn set_mute(mic: bool, m: bool) {
    if let Some(e) = endpoint(mic) {
        let _ = unsafe { e.SetMute(m, null()) };
    }
}
