# ==============================================================================
# GENERATED FILE - DO NOT EDIT.
# Rendered by `tools/manifest-gen` (cargo run -p manifest-gen) from `tools/scripts/install-manifest.toml`.
# The manifest is the ONE source of truth; this is a mechanical projection.
# Edit the manifest and regenerate. CI drift-check (`manifest-gen --check`)
# fails loud if this file is stale or hand-edited.
# ==============================================================================

$script:ContinuumManifest = [ordered]@{
  'gsudo' = @{ order = 5; tier = 0; accept = 'gsudo.exe --version'; source = @{ type = 'winget'; id = 'gerardog.gsudo'; scope = 'user' } }
  'rust' = @{ order = 10; tier = 0; accept = 'rustc --version'; source = @{ type = 'winget'; id = 'Rustlang.Rustup'; scope = 'user' } }
  'gh' = @{ order = 20; tier = 0; accept = 'gh --version'; source = @{ type = 'winget'; id = 'GitHub.cli' } }
  'gh-auth' = @{ order = 25; tier = 0; flags = @('grid'); accept = 'gh auth status'; source = @{ type = 'command'; run = 'gh auth login --hostname github.com --git-protocol https --web' } }
  'airc' = @{ order = 26; tier = 0; accept = 'airc --help'; source = @{ type = 'curl-sh'; url = 'https://raw.githubusercontent.com/CambrianTech/airc/canary/install.ps1' } }
  'airc-firewall' = @{ order = 27; tier = 0; flags = @('grid'); applies = 'has-airc'; accept = 'AIRC public setup verifies effective TCP/UDP LocalSubnet policy for the installed executable'; source = @{ type = 'command'; run = 'AIRC install.ps1 -FirewallOnly -AircPath <installed-executable>' } }
  'manifest-gen' = @{ order = 28; tier = 3; flags = @('dev'); accept = 'cargo run -q -p manifest-gen -- --check'; source = @{ type = 'command'; run = 'cargo run -q -p manifest-gen' } }
  'msvc' = @{ order = 30; tier = 3; flags = @('dev'); accept = 'vswhere -latest -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath'; source = @{ type = 'winget'; id = 'Microsoft.VisualStudio.2022.BuildTools'; override = '--wait --quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended' } }
  'cmake' = @{ order = 40; tier = 3; flags = @('dev'); accept = 'cmake --version'; source = @{ type = 'archive'; url = 'https://github.com/Kitware/CMake/releases/download/v4.4.2/cmake-4.4.2-windows-x86_64.zip'; version = '4.4.2'; sha256 = 'e8139d85b3813bc38833142ae1940472e9a587e9b5d2718ac1804c60f4e57a64'; extract = 'strip-top-dir' }; runtime_path = @('~/.continuum/tools/cmake/bin') }
  'xz-decoder' = @{ order = 49; tier = 3; flags = @('dev'); accept = 'xz --version'; source = @{ type = 'archive'; url = 'https://github.com/tukaani-project/xz/releases/download/v5.8.4/xz-5.8.4-windows.zip'; version = '5.8.4'; sha256 = 'f31af7638391ecf286d48bc8555ce6e131691a1c52a9e44303bce57069e9de56'; extract = 'preserve-tree' } }
  'llvm-libclang' = @{ order = 50; tier = 3; flags = @('dev'); accept = 'test-path ~/.continuum/tools/llvm/bin/libclang.dll'; source = @{ type = 'archive'; url = 'https://github.com/llvm/llvm-project/releases/download/llvmorg-18.1.8/clang+llvm-18.1.8-x86_64-pc-windows-msvc.tar.xz'; version = '18.1.8'; sha256 = '22c5907db053026cc2a8ff96d21c0f642a90d24d66c23c6d28ee7b1d572b82e8'; extract = 'members:*/bin/libclang.dll,*/lib/clang/*' }; runtime_path = @('~/.continuum/tools/llvm/bin') }
  'cuda' = @{ order = 60; tier = 3; flags = @('dev'); applies = 'has-nvidia'; accept = 'nvcc --version >= 12.8'; source = @{ type = 'redist'; version = '12.9.1'; manifest = 'https://developer.download.nvidia.com/compute/cuda/redist/redistrib_12.9.1.json'; components = @('cuda_nvcc', 'cuda_cudart', 'libcublas', 'libcurand', 'cuda_nvrtc', 'cuda_cccl', 'cuda_nvml_dev') }; runtime_path = @('~/.continuum/cuda-*/Library/bin', '~/.continuum/cuda-toolkit/bin') }
  'onnxruntime' = @{ order = 70; tier = 2; applies = 'has-nvidia'; accept = 'test-path ~/.continuum/lib/onnxruntime.dll'; source = @{ type = 'archive'; url = 'https://github.com/microsoft/onnxruntime/releases/download/v1.23.0/onnxruntime-win-x64-gpu-1.23.0.zip'; version = '1.23.0'; sha256 = 'ec423825a8782c0bbd5cbfabcd984363fbb99ff084afae128719690d4db7f8d5'; extract = 'strip-top-dir' } }
  'poppler' = @{ order = 71; tier = 2; accept = 'pdfinfo -v; pdftotext -v; pdftoppm -v'; source = @{ type = 'archive'; url = 'https://github.com/oschwartz10612/poppler-windows/releases/download/v26.09.0-0/Release-26.09.0-0.zip'; version = '26.09.0-0'; sha256 = '7a6f256a0ddf7536182246a5733331bf4677cbcc34f4663774947ad34556c8d0'; extract = 'strip-top-dir' }; runtime_path = @('~/.continuum/tools/poppler/Library/bin') }
  'espeak-ng' = @{ order = 72; tier = 2; accept = 'espeak-ng --version'; source = @{ type = 'winget'; id = 'eSpeak-NG.eSpeak-NG' } }
  'build-core' = @{ order = 90; tier = 3; flags = @('dev'); accept = 'continuum-core-server.exe boots past the GPU-detection gate on the target device'; build = @{ features = 'cuda,load-dynamic-ort'; profile = 'release'; crt = 'static'; cmake_generator = 'Visual Studio 17 2022'; msvc_host = 'vs2022' } }
  'run' = @{ order = 100; tier = 3; accept = 'continuum-core-server binary present + serves TCP 9100' }
}
# GENERATED by tools/manifest-gen from paging/disk_capacity.rs. DO NOT EDIT.
# First-install projection; CI checks source drift and Rust/PowerShell parity.
$script:DiskCapacityBasisPoints = 9500
function Test-CoreProjectedDiskCapacity {
    param([uint64]$Used, [uint64]$Capacity, [uint64]$Projected, [uint64]$BasisPoints = $script:DiskCapacityBasisPoints)
    if ($Capacity -eq 0 -or $BasisPoints -eq 0 -or $BasisPoints -gt 10000) { return $false }
    # Decimal preserves every u64 and the intermediate product; saturate BEFORE division.
    $maximum = [decimal][uint64]::MaxValue
    $sum = [Math]::Min($maximum, ([decimal]$Used + [decimal]$Projected))
    $limit = [Math]::Floor([Math]::Min($maximum, ([decimal]$Capacity * [decimal]$BasisPoints)) / 10000)
    return $sum -le $limit
}
$script:DiskCapacityParityCases = @(
    ,@('949', '1000', '1', '9500', $true)
    ,@('950', '1000', '1', '9500', $false)
    ,@('0', '0', '0', '9500', $false)
    ,@('0', '1000', '1', '0', $false)
    ,@('0', '1000', '1', '10001', $false)
    ,@('18446744073709551615', '18446744073709551615', '1', '9500', $false)
    ,@('0', '18446744073709551615', '1', '9500', $true)
    ,@('1', '1000', '999', '10000', $true)
)
