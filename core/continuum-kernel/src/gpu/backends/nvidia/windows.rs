//! Process-local physical video-memory usage on a Windows display driver.
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ERROR_NOT_FOUND,
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
};

pub(super) enum ProcessMemory {
    Display(Option<IDXGIAdapter3>),
    Compute,
    Unknown,
}

impl ProcessMemory {
    pub(super) fn detect(name: &str) -> Self {
        let driver = crate::system_resources::bounded_command::probe(
            "nvidia-smi",
            &["--query-gpu=driver_model.current", "--format=csv,noheader"],
            super::NVIDIA_PROBE_TIMEOUT,
        );
        match driver.stdout_if_ok().and_then(|s| s.lines().next()).map(str::trim) {
            Some("WDDM") => Self::Display(display_adapter(name)),
            Some("TCC") => Self::Compute,
            _ => Self::Unknown,
        }
    }

    pub(super) async fn bytes(&self) -> Option<u64> {
        match self {
            Self::Compute => super::query_process_bytes().await,
            Self::Display(Some(adapter)) => {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                // SAFETY: the interface owns the adapter, and info lives through the call.
                unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.ok()?;
                Some(info.CurrentUsage)
            }
            Self::Display(None) | Self::Unknown => None,
        }
    }
}

fn display_adapter(name: &str) -> Option<IDXGIAdapter3> {
    // SAFETY: DXGI returns reference-counted interfaces, owned by the returned values.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut selected = None;
    for index in 0.. {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(_) => return None,
        };
        let desc = unsafe { adapter.GetDesc1() }.ok()?;
        let end = desc.Description.iter().position(|v| *v == 0)?;
        if desc.VendorId == 0x10de && String::from_utf16(&desc.Description[..end]).ok()? == name {
            if selected.is_some() {
                return None; // identical names do not identify a board
            }
            selected = Some(adapter.cast().ok()?);
        }
    }
    selected
}
