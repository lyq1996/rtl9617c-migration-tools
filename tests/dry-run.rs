// SPDX-License-Identifier: GPL-2.0-only
//! Dry run against a boot-partition backup file, no device involved.
//!
//! Defaults to the files in `tests/fixtures/`:
//!
//!   cargo test --test dry-run -- --nocapture
//!
//! `MIGRATION_BOOT_BACKUP` / `MIGRATION_UPLOAD` override the defaults.

use rtl9617c_migration_tools::{board, fip, loader};

/// Env var wins; otherwise fall back to tests/fixtures/<fallback>.
fn read_input(env: &str, fallback: &str) -> Option<Vec<u8>> {
    if let Ok(path) = std::env::var(env) {
        return Some(
            std::fs::read(&path).unwrap_or_else(|error| panic!("read {path} from {env}: {error}")),
        );
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fallback);
    std::fs::read(&path).ok()
}

fn short(digest: [u8; 32]) -> String {
    digest[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn fixture() -> Option<(Vec<u8>, Vec<u8>)> {
    let current = read_input("MIGRATION_BOOT_BACKUP", "stock-mtd0.bin")?;
    let upload = read_input("MIGRATION_UPLOAD", "boot.bin")?;
    assert_eq!(
        current.len(),
        fip::BOOT_SIZE,
        "backup must be the boot partition"
    );
    Some((current, upload))
}

/// Prints how the tool handles the upload.
#[test]
fn probe_reports_the_plan_outcome() {
    let Some((current, upload)) = fixture() else {
        eprintln!("skip: tests/fixtures/stock-mtd0.bin + boot.bin not present");
        return;
    };
    match loader::plan(&current, &upload) {
        Ok(plan) => {
            let (bl2, bl31) = fip::boot_chain(&plan.image).expect("selected image must parse");
            println!(
                "ACCEPT: bl2 {}, bl31 {}, bl33 {} bytes at slot offset 0x{:x}, capacity {}, headroom {}",
                short(fip::sha256(&bl2)),
                short(fip::sha256(&bl31)),
                plan.bl33_size,
                plan.bl33_offset,
                plan.bl33_capacity,
                plan.headroom()
            );
        }
        Err(error) => println!("REJECT: {error}"),
    }
}

#[test]
fn full_image_preserves_the_device() {
    let Some((current, upload)) = fixture() else {
        eprintln!("skip: tests/fixtures/stock-mtd0.bin + boot.bin not present");
        return;
    };

    let plan = loader::plan(&current, &upload).expect("the packaged boot image must be accepted");
    let image = &plan.image;

    // GPT GUIDs/crc fields legitimately differ between units and batches;
    // `preserves_layout` below checks the invariant part of those areas.

    for offset in fip::FIP_OFFSETS {
        let old =
            fip::parse(&current[offset..offset + fip::FIP_SIZE]).expect("the stock FIP must parse");
        let new =
            fip::parse(&image[offset..offset + fip::FIP_SIZE]).expect("the new FIP must parse");
        assert_eq!(old.entries.len(), new.entries.len(), "entry count changed");
    }

    assert_eq!(
        &image[0x4_0000..0x10_0000],
        &image[0x10_0000..0x1c_0000],
        "the two FIP copies diverge"
    );

    // BL2/BL31 may differ between factory batches of the same model.
    let current_digests = fip::payload_digests(&current[0x4_0000..0x4_0000 + fip::FIP_SIZE])
        .expect("the device FIP must parse");
    let upload_digests = fip::payload_digests(&image[0x4_0000..0x4_0000 + fip::FIP_SIZE])
        .expect("the upload FIP must parse");
    let current_board = board::identify_boot(&current_digests).expect("device is a known model");
    let upload_board = board::identify_boot(&upload_digests).expect("upload is a known model");
    assert_eq!(
        current_board.compatible, upload_board.compatible,
        "cross-model images must be refused"
    );

    fip::preserves_layout(image, &current)
        .expect("the packaged image must pass the layout-preservation gates");
}

/// A tar set must select the image carrying this unit's own boot chain.
#[test]
fn image_set_selects_the_device_own_boot_chain() {
    let Some(current) = read_input("MIGRATION_BOOT_BACKUP", "stock-mtd0.bin") else {
        return;
    };
    let Some(set) = read_input("MIGRATION_BOOT_SET", "boot-images.tar") else {
        eprintln!("skip: MIGRATION_BOOT_SET not set and no tests/fixtures/boot-images.tar");
        return;
    };
    let plan = loader::plan(&current, &set).expect("a matching image must be found");
    assert_eq!(
        fip::boot_chain(&plan.image).unwrap(),
        fip::boot_chain(&current).unwrap(),
        "the selected image must carry this unit's BL2/BL31"
    );
}

/// A bare U-Boot upload is refused with guidance, not silently patched.
#[test]
fn bare_u_boot_uploads_are_refused() {
    let Some((current, _)) = fixture() else {
        eprintln!("skip: tests/fixtures/stock-mtd0.bin + boot.bin not present");
        return;
    };
    let small = vec![0u8; 0x500];
    let error = loader::plan(&current, &small).unwrap_err();
    assert!(error.contains("complete"), "{error}");
}
