//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`. Only a Windows target has D3D12.

fn main() {
    println!("cargo:rustc-check-cfg=cfg(vodka_probe_offsets)");
    println!("cargo:rustc-check-cfg=cfg(vodka_ground_rows)");
    println!("cargo:rustc-check-cfg=cfg(vodka_local_mesh_db)");
    println!("cargo:rerun-if-env-changed=VODKA_LAB_ASD_INCLUDE");
    println!("cargo:rerun-if-changed=d3d12ma");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var_os("CARGO_FEATURE_LOCAL_PERFORMANCE").is_some()
        && std::env::var_os("CARGO_FEATURE_CONTINUATION").is_none()
        && std::env::var_os("CARGO_FEATURE_DIAGNOSTICS").is_none()
    {
        println!("cargo:rerun-if-env-changed=DXC");
        if let Some(compiler) = std::env::var_os("DXC") {
            let compiler = std::path::PathBuf::from(compiler);
            if compiler.is_absolute() && compiler.is_file() {
                println!("cargo:rerun-if-changed={}", compiler.display());
                if compile_probe_offsets(&compiler).is_some() {
                    println!("cargo:rustc-cfg=vodka_probe_offsets");
                }
                if compile_ground_rows(&compiler).is_some() {
                    println!("cargo:rustc-cfg=vodka_ground_rows");
                }
            }
        }
    }
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        // Avoid MSVC 17.10+ constexpr std::mutex ABI break (0xc0000005 in MSVCP140.dll!_Mtx_lock
        // on machines with Visual C++ Redistributable < 14.40).
        .define("_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR", None)
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false);
    if std::env::var_os("CARGO_FEATURE_COMPILER_TRIALS").is_some()
        && std::env::var_os("CARGO_FEATURE_CONTINUATION").is_none()
    {
        build.define("LARP_TEXTURE_INFO_TRIALS", None);
    }
    // The shim catches what its counts throw (`d3d12ma/shim.cpp`); without
    // `/EHsc` MSVC catches it but runs no destructor on the way, so a lock
    // taken by a guard stays taken. GCC and Clang unwind by default.
    // (LarpCity PR #5691.)
    if build.get_compiler().is_like_msvc() {
        build.flag("/EHsc");
    }
    build.compile("larp_d3d12ma");
    // Keep MSVC's SEH in plain C, separate from the C++ shim's /EHsc.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    {
        cc::Build::new().file("d3d12ma/seh_guard.c").compile("larp_seh_guard");
        if std::env::var_os("CARGO_FEATURE_LOCAL_PERFORMANCE").is_some()
            && std::env::var_os("CARGO_FEATURE_CONTINUATION").is_none()
            && std::env::var_os("CARGO_FEATURE_DIAGNOSTICS").is_none()
            && let Some(headers) = std::env::var_os("VODKA_LAB_ASD_INCLUDE")
        {
            // The optional interfaces must match the packaged Agility SDK.
            let headers = std::path::PathBuf::from(headers);
            assert!(headers.is_absolute() && headers.join("d3d12.h").is_file());
            println!("cargo:rerun-if-changed={}", headers.display());
            println!("cargo:rerun-if-changed=src/host/asd.cpp");
            cc::Build::new()
                .cpp(true)
                .std("c++17")
                .flag("/EHsc")
                .include(headers)
                .file("src/host/asd.cpp")
                .compile("vodka_local_mesh_db");
            println!("cargo:rustc-cfg=vodka_local_mesh_db");
        }
    }
    // MinGW needs libuuid.a for D3D12MA's IID_IUnknown (PR #356).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        println!("cargo:rustc-link-lib=uuid");
    }
}

// Keep the packaged replacements, their driver keys and all offline preparation
// intact. These two additional payloads live only inside this private binary.
// At runtime we require both the validated stock and exact compiled output.
fn compile_probe_offsets(compiler: &std::path::Path) -> Option<()> {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR")?);
    let old = "uint sum = base_off + off;\n    return min(select(sum < base_off, off, sum), RAW_MAX_OFFSET);";
    let new = "const uint limit = RAW_MAX_OFFSET - base_off;\n    return base_off + min(off, limit);";
    for (key, calls) in [("2dc364df5d3278b8", 6), ("940c2635dc1312f4", 8)] {
        let stock = format!("../../shaders/replace/{key}.compute.hlsl");
        println!("cargo:rerun-if-changed={stock}");
        let text = std::fs::read_to_string(stock).ok()?.replace("\r\n", "\n");
        if text.matches(old).count() != 1 || text.matches("raw_off(").count() != calls + 1 {
            return None;
        }
        let temp = out.join(format!("{key}.probe.hlsl"));
        let blob = out.join(format!("{key}.probe.dxil"));
        std::fs::write(&temp, text.replacen(old, new, 1)).ok()?;
        let result = std::process::Command::new(compiler)
            .args(["-nologo", "-T", "cs_6_6", "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"])
            .arg(temp).arg("-Fo").arg(blob).output().ok()?;
        if !result.status.success() {
            return None;
        }
    }
    Some(())
}

// Only whole, contiguous material vectors in the reviewed pixel shader.
// The byte base is zero or entry << 4. Every field offset is a multiple
// of 16, so even after uint wrap the last dword (+12) cannot wrap again.
// Keep the original dword index and descriptor at each site. No widening
// across unused components, extra reads, or movement across branches.
fn compile_ground_rows(compiler: &std::path::Path) -> Option<()> {
    // One-based source line, width, raw slot variable, dword index variable.
    const GROUPS: [(usize, u8, u32, u32); 25] = [
        (257, 4, 348, 350), (259, 4, 348, 369), (264, 2, 348, 398), (269, 3, 348, 414),
        (305, 4, 503, 506), (2451, 4, 5056, 5059), (2470, 4, 5056, 5163),
        (2472, 4, 5056, 5183), (2474, 4, 5056, 5203), (2476, 4, 5056, 5223),
        (2482, 4, 5056, 5243), (2694, 2, 5732, 5742), (2696, 2, 5732, 5754),
        (2698, 2, 5732, 5766), (2700, 4, 5732, 5778), (2778, 2, 5964, 5968),
        (3056, 2, 6583, 6586), (3333, 2, 7205, 7208), (3586, 2, 7676, 7727),
        (3808, 4, 8229, 8232), (3810, 4, 8229, 8251), (3818, 4, 8229, 8297),
        (3880, 4, 8444, 8447), (3952, 4, 8618, 8622), (4712, 3, 10254, 10258),
    ];
    let stock = std::path::Path::new("../../shaders/replace/d4f7cbbbf181e452.pixel.hlsl");
    println!("cargo:rerun-if-changed={}", stock.display());
    let mut rows: Vec<_> = std::fs::read_to_string(stock).ok()?.lines().map(str::to_owned).collect();
    for (number, width, slot, index) in GROUPS {
        let row = rows.get_mut(number - 1)?;
        let (dst, rhs) = row.split_once(" = ")?;
        let mut words = format!("raw_at(_{slot}).Load<uint>(_{index} * 4 + 0)");
        for lane in 1..width {
            words.push_str(&format!(", raw_at(_{slot}).Load<uint>((_{index} + {lane}u) * 4 + 0)"));
        }
        if !dst.trim_start().starts_with(&format!("float{width} _"))
            || rhs != format!("asfloat(uint{width}({words}));")
        {
            return None;
        }
        *row = format!("{dst} = asfloat(raw_at(_{slot}).Load{width}(_{index} * 4u));");
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR")?).join("ground_rows");
    std::fs::create_dir_all(&out).ok()?;
    let grouped = out.join("grouped.hlsl");
    rows.push(String::new());
    std::fs::write(&grouped, rows.join("\n")).ok()?;
    // Only the test uses the independent stock regeneration. Play always
    // checks the actual bytes supplied to ordinary pipeline creation.
    for (src, name) in [(stock, "stock.dxil"), (grouped.as_path(), "grouped.dxil")] {
        let result = std::process::Command::new(compiler)
            .args(["-nologo", "-T", "ps_6_6", "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"])
            .arg(src).arg("-Fo").arg(out.join(name)).output().ok()?;
        if !result.status.success() {
            return None;
        }
    }
    Some(())
}
