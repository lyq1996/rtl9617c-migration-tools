// SPDX-License-Identifier: GPL-2.0-only

use crate::board;
use crate::fip::{self, BOOT_SIZE, FIP_OFFSETS, FIP_SIZE, UUID_BL33};
use crate::package;

#[derive(Debug, Clone)]
pub struct Plan {
    pub image: Vec<u8>,
    pub bl33_offset: usize,
    pub bl33_size: usize,
    pub bl33_capacity: usize,
    pub board: Option<&'static board::Board>,
    pub unknown_variant: bool,
    pub warning: String,
}

impl Plan {
    pub fn headroom(&self) -> usize {
        self.bl33_capacity.saturating_sub(self.bl33_size)
    }
}

fn prefix(digest: &[u8; 32]) -> String {
    digest[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn plan(current: &[u8], upload: &[u8]) -> Result<Plan, String> {
    if current.len() != BOOT_SIZE {
        return Err(format!(
            "The boot partition is {} bytes; this platform uses {BOOT_SIZE}",
            current.len()
        ));
    }

    // BL2/BL31 are device-pinned. Never overwrite them with another batch's
    // copy: select the image that already carries this unit's exact bytes.
    let current_chain = fip::boot_chain(current)
        .map_err(|error| format!("The boot partition on this device cannot be parsed: {error}"))?;

    let mut selected: Option<(String, Vec<u8>, [fip::Fip; 2])> = None;
    for (name, image) in package::entries(upload)? {
        if image.len() != BOOT_SIZE {
            continue;
        }
        let Ok(parsed) = fip::parse_boot_image(&image) else {
            continue;
        };
        let first = FIP_OFFSETS[0];
        if image[first..first + FIP_SIZE] != image[FIP_OFFSETS[1]..FIP_OFFSETS[1] + FIP_SIZE] {
            continue;
        }
        let Ok(chain) = fip::boot_chain(&image) else {
            continue;
        };
        if chain == current_chain {
            selected = Some((name, image, parsed));
            break;
        }
    }

    let (_name, upload, parsed) = match selected {
        Some(found) => found,
        None => {
            if upload.len() == BOOT_SIZE {
                return Err(match fip::preserves_device(upload, current) {
                    Ok(()) => "No boot image matches this unit".to_string(),
                    Err(error) => error,
                });
            }
            let bl2 = fip::sha256(&current_chain.0);
            let bl31 = fip::sha256(&current_chain.1);
            return Err(format!(
                "No image in the boot-image set matches this unit's BL2 ({}) / BL31 ({})",
                prefix(&bl2),
                prefix(&bl31)
            ));
        }
    };

    fip::preserves_device(&upload, current)?;

    let entry = parsed[0].require(&UUID_BL33, "BL33/U-Boot")?.clone();
    let current_digests =
        fip::payload_digests(&current[FIP_OFFSETS[0]..FIP_OFFSETS[0] + FIP_SIZE])
            .map_err(|error| format!("The boot partition on this device cannot be parsed: {error}"))?;
    let board = board::identify_boot(&current_digests);
    let unknown_variant = board.is_none();
    let warning = if unknown_variant {
        "The device's BL2/BL31 are not in the known board table; flashing an \
         unknown variant requires manual confirmation"
            .to_string()
    } else {
        String::new()
    };

    Ok(Plan {
        bl33_offset: entry.offset,
        bl33_size: entry.size,
        bl33_capacity: parsed[0].capacity(&entry, FIP_SIZE),
        image: upload.to_vec(),
        board,
        unknown_variant,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board;
    use crate::fip::fixture::{arm64, boot_image};

    fn board(name: &str) -> &'static board::Board {
        board::all()
            .iter()
            .find(|board| board.name == name)
            .expect("board is configured")
    }

    fn u_boot(len: usize, unit: &board::Board) -> Vec<u8> {
        let tree = crate::dtb::fixture::blob(&unit.name, &[&unit.compatible, "realtek,rtl9617c"]);
        assert!(len > tree.len() + 8);
        let mut data = vec![0x33u8; len];
        data[..4].copy_from_slice(&0x1400_000au32.to_le_bytes());
        let start = (len - tree.len()) & !7;
        data[start..start + tree.len()].copy_from_slice(&tree);
        data
    }

    fn stock(unit: &board::Board) -> Vec<u8> {
        let (bl2, bl31) = match unit.name.as_str() {
            "PT1500-H10-CT-2P5G" | "PT1570-H10-CT-2P5G" => (0x20680, 0x1e4d8),
            _ => (0x20718, 0x1e5a0),
        };
        boot_image(
            &arm64(bl2, 0x11),
            &arm64(bl31, 0x22),
            &u_boot(0x900, unit),
            6,
        )
    }

    #[test]
    fn accepts_the_devices_own_image() {
        let unit = board("TYFZA1-2P5G");
        let current = stock(unit);
        let plan = plan(&current, &current).unwrap();
        assert_eq!(plan.image, current);
    }

    #[test]
    fn identifies_the_stock_fixture() {
        let current = include_bytes!("../tests/fixtures/stock-mtd0.bin");
        let outcome = plan(current, current).unwrap();
        assert_eq!(outcome.board.unwrap().name, "PT1500-H10-CT-2P5G");
    }

    #[test]
    fn accepts_a_replaced_bl33() {
        let mut current = include_bytes!("../tests/fixtures/stock-mtd0.bin").to_vec();
        current[FIP_OFFSETS[0] + 0x3f000] ^= 0xff;
        current[FIP_OFFSETS[1] + 0x3f000] ^= 0xff;
        let outcome = plan(&current, &current).unwrap();
        assert!(!outcome.unknown_variant);
        assert!(outcome.warning.is_empty());
    }

    #[test]
    fn flags_an_unknown_bl2() {
        let mut current = include_bytes!("../tests/fixtures/stock-mtd0.bin").to_vec();
        current[FIP_OFFSETS[0] + 0x1a0] ^= 0xff;
        current[FIP_OFFSETS[1] + 0x1a0] ^= 0xff;
        let outcome = plan(&current, &current).unwrap();
        assert!(outcome.unknown_variant);
        assert!(outcome.warning.contains("BL2/BL31"));
    }

    #[test]
    fn rejects_uploads_that_are_not_full_boot_images() {
        let unit = board("TYFZA1-2P5G");
        let current = stock(unit);
        for upload in [&[][..], &[0u8; 0x100][..], u_boot(0x500, unit).as_slice()] {
            let error = plan(&current, upload).unwrap_err();
            assert!(error.contains("complete"), "{error}");
        }
    }

    #[test]
    fn accepts_an_image_with_rebuilt_certificates_and_a_new_payload() {
        let unit = board("TYFZA1-2P5G");
        let current = stock(unit);
        let replacement = arm64(0x800, 0x44);
        let mut upload = current.clone();
        {
            let slot = FIP_OFFSETS[0];
            let fip = fip::parse(&current[slot..slot + FIP_SIZE]).unwrap();
            let bl33 = fip.require(&UUID_BL33, "BL33").unwrap();
            // Overwrite the BL33 payload and every certificate byte: the
            // shape a re-signed chain produces.
            upload[slot + bl33.offset..slot + bl33.offset + replacement.len()]
                .copy_from_slice(&replacement);
            upload[slot + bl33.offset + bl33.size..slot + bl33.offset + bl33.size + 24].fill(0x77);
            let directory = slot + bl33.entry_offset + 24..slot + bl33.entry_offset + 32;
            upload[directory.start..directory.end]
                .copy_from_slice(&(replacement.len() as u64).to_le_bytes());
            let slot_bytes = upload[slot..slot + FIP_SIZE].to_vec();
            for offset in FIP_OFFSETS {
                upload[offset..offset + FIP_SIZE].copy_from_slice(&slot_bytes);
            }
        }
        let plan = plan(&current, &upload).unwrap();
        fip::preserves_device(&plan.image, &current).unwrap();
    }

    #[test]
    fn refuses_a_complete_image_built_for_another_board() {
        let unit = board("PT1500-H10-CT-2P5G");
        let other = stock(board("TYFZA1-2P5G"));
        let error = plan(&stock(unit), &other).unwrap_err();
        assert!(error.contains("another board"), "{error}");
    }

    #[test]
    fn refuses_slots_that_disagree_outside_the_payload_checks() {
        let unit = board("TYFZA1-2P5G");
        let mut upload = stock(unit);
        upload[FIP_OFFSETS[1] + 0xb1000] ^= 0xff;
        let error = plan(&stock(unit), &upload).unwrap_err();
        assert!(error.contains("disagree"), "{error}");
    }

    #[test]
    fn rejects_a_wrong_sized_device() {
        let unit = board("TYFZA1-2P5G");
        let error = plan(&stock(unit)[..0x1000], &stock(unit)).unwrap_err();
        assert!(error.contains("boot partition is"), "{error}");
    }
}
