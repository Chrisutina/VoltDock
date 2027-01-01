//! Build script: validates precompiled D3D11 shader manifest integrity (P2-06)
//! and requires Windows manifest + icon resource embedding in release builds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

#[derive(Deserialize)]
struct ShaderManifest {
    renderer: String,
    version: String,
    hlsl_sha256: String,
    shaders: BTreeMap<String, String>,
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

fn verify_shader_manifest() {
    let manifest_path = Path::new("resources/shaders/manifest.json");
    println!("cargo:rerun-if-changed={}", manifest_path.display());
    println!("cargo:rerun-if-changed=Cargo.lock");
    let raw = std::fs::read_to_string(manifest_path)
        .expect("missing resources/shaders/manifest.json (N-P2-09)");
    let manifest: ShaderManifest = serde_json::from_str(&raw)
        .expect("invalid JSON in resources/shaders/manifest.json (N-P2-09)");

    assert_eq!(
        manifest.renderer, "gpui_renderer_d3d11",
        "unexpected renderer in shader manifest: {}",
        manifest.renderer
    );
    assert_eq!(
        manifest.version, "0.3.0",
        "shader manifest version mismatch: {}",
        manifest.version
    );
    assert!(
        manifest.hlsl_sha256.len() == 64
            && manifest.hlsl_sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid hlsl_sha256 digest in shader manifest: {}",
        manifest.hlsl_sha256
    );

    // Confirm Cargo.lock pins the exact same renderer + version!
    if let Ok(lock) = std::fs::read_to_string("Cargo.lock") {
        let needle = format!(
            "name = \"{}\"\nversion = \"{}\"",
            manifest.renderer, manifest.version
        );
        let needle_crlf = format!(
            "name = \"{}\"\r\nversion = \"{}\"",
            manifest.renderer, manifest.version
        );
        assert!(
            lock.contains(&needle) || lock.contains(&needle_crlf),
            "Cargo.lock does not match shader manifest {} {}",
            manifest.renderer,
            manifest.version
        );
    }

    // If gpui_renderer_d3d11 source shaders.hlsl is present in CARGO_HOME registry cache,
    // verify its exact SHA-256 against manifest.hlsl_sha256!
    if let Ok(cargo_home) = std::env::var("CARGO_HOME") {
        let reg_src = Path::new(&cargo_home).join("registry").join("src");
        if let Ok(entries) = std::fs::read_dir(&reg_src) {
            let folder = format!("{}-{}", manifest.renderer, manifest.version);
            for entry in entries.flatten() {
                let candidate = entry.path().join(&folder).join("src").join("shaders.hlsl");
                if candidate.is_file() {
                    let hlsl_bytes = std::fs::read(&candidate)
                        .unwrap_or_else(|e| panic!("failed reading {}: {e}", candidate.display()));
                    let actual_hlsl = sha256_hex(&hlsl_bytes);
                    assert_eq!(
                        actual_hlsl, manifest.hlsl_sha256,
                        "shaders.hlsl SHA-256 mismatch with manifest (stale .cso bundle!)"
                    );
                    break;
                }
            }
        }
    }

    assert_eq!(
        manifest.shaders.len(),
        16,
        "expected exactly 16 unique .cso shaders in manifest, found {}",
        manifest.shaders.len()
    );

    // Ensure disk directory contains the exact same unique .cso set (no orphan/extra shaders).
    let mut disk_csos = BTreeSet::new();
    for entry in std::fs::read_dir("resources/shaders")
        .expect("missing resources/shaders directory")
        .flatten()
    {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) == Some("cso") {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .expect("utf-8 shader filename")
                .to_string();
            disk_csos.insert(name);
        }
    }
    let manifest_csos: BTreeSet<String> = manifest.shaders.keys().cloned().collect();
    assert_eq!(
        disk_csos, manifest_csos,
        "resources/shaders/*.cso set drifted from manifest.json"
    );

    for (filename, expected_sha) in &manifest.shaders {
        let cso_path = Path::new("resources/shaders").join(filename);
        println!("cargo:rerun-if-changed={}", cso_path.display());
        let bytes = std::fs::read(&cso_path)
            .unwrap_or_else(|e| panic!("missing shader {}: {e}", cso_path.display()));
        assert!(
            bytes.starts_with(b"DXBC"),
            "invalid DXBC header in {}",
            cso_path.display()
        );
        let actual_sha = sha256_hex(&bytes);
        assert_eq!(
            &actual_sha, expected_sha,
            "shader SHA-256 mismatch for {} (manifest stale after renderer upgrade?)",
            filename
        );
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources/voltdock.rc");
    println!("cargo:rerun-if-changed=resources/voltdock.manifest.xml");
    println!("cargo:rerun-if-changed=icons/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        verify_shader_manifest();
        let version = [
            concat!("VD_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
            concat!("VD_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
            concat!("VD_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
            concat!("VD_VERSION=", env!("CARGO_PKG_VERSION")),
        ];
        embed_resource::compile("resources/voltdock.rc", version)
            .manifest_required()
            .expect("failed to compile & embed Windows manifest + icon resource");
    }
}
