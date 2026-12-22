use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = dir.join("recwren.manifest");
    println!("cargo:rerun-if-changed=recwren.manifest");
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());

    let res = Path::new(&env::var("OUT_DIR").unwrap()).join("icons.res");
    let groups = [(1, dir.join("icons/app.ico")), (2, dir.join("icons/idle.ico"))];
    fs::write(&res, icon_resources(&groups)).unwrap();
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

/// Writes each .ico as an icon group into a compiled resource file, which the linker accepts
/// directly, so the build needs no resource compiler. Group 1 is the exe icon.
fn icon_resources(groups: &[(u16, PathBuf)]) -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    let mut res = Vec::new();
    resource(&mut res, 0, 0, 0, &[]);
    let mut next = 1u16;
    for (group, path) in groups {
        let ico = fs::read(path).unwrap();
        let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
        let mut directory = ico[..6].to_vec();
        for entry in ico[6..6 + 16 * count].chunks(16) {
            let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            resource(&mut res, RT_ICON, next, 0x1010, &ico[offset..offset + size]);
            directory.extend_from_slice(&entry[..12]);
            directory.extend(next.to_le_bytes());
            next += 1;
        }
        resource(&mut res, RT_GROUP_ICON, *group, 0x1030, &directory);
    }
    res
}

fn resource(res: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    for word in [0xffff, kind, 0xffff, id] {
        res.extend(u16::to_le_bytes(word));
    }
    res.extend(0u32.to_le_bytes());
    res.extend(flags.to_le_bytes());
    res.extend([0; 10]);
    res.extend(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
