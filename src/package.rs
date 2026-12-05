// SPDX-License-Identifier: GPL-2.0-only

use crate::fip::BOOT_SIZE;

const BLOCK: usize = 512;

fn cstr(raw: &[u8]) -> String {
    let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_string()
}

/// Return the regular-file members of an uncompressed ustar archive.
///
/// A single 2 MiB boot image is accepted unchanged, so existing users do not
/// need a package. A package is just a tar with one boot image per firmware
/// batch; the loader picks the member whose BL2/BL31 bytes match the device.
pub fn entries(upload: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if upload.len() == BOOT_SIZE {
        return Ok(vec![("boot.bin".to_string(), upload.to_vec())]);
    }
    if upload.len() < BLOCK || upload.len() % BLOCK != 0 {
        return Err(format!(
            "The upload is {} bytes. Upload a complete {BOOT_SIZE}-byte boot image \
             or an uncompressed tar archive of boot images",
            upload.len()
        ));
    }

    let mut members = Vec::new();
    let mut offset = 0usize;
    while offset + BLOCK <= upload.len() {
        let header = &upload[offset..offset + BLOCK];
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let name = cstr(&header[..100]);
        let prefix = cstr(&header[345..500]);
        let name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size_text = cstr(&header[124..136]);
        let size = usize::from_str_radix(&size_text, 8).map_err(|error| {
            format!("Invalid tar member size {size_text:?} for {name}: {error}")
        })?;
        let typeflag = header[156];
        let data_start = offset + BLOCK;
        let data_end = data_start
            .checked_add(size)
            .filter(|end| *end <= upload.len())
            .ok_or_else(|| format!("Tar member {name} is truncated"))?;
        if typeflag == 0 || typeflag == b'0' {
            members.push((name, upload[data_start..data_end].to_vec()));
        }
        offset = data_start + size.div_ceil(BLOCK) * BLOCK;
    }

    if members.is_empty() {
        return Err("No regular-file members found in the tar archive".to_string());
    }
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str, size: usize) -> [u8; BLOCK] {
        let mut block = [0u8; BLOCK];
        block[..name.len()].copy_from_slice(name.as_bytes());
        block[124..136].copy_from_slice(format!("{:011o}\0", size).as_bytes());
        block[156] = b'0';
        block[257..263].copy_from_slice(b"ustar\0");
        block[263..265].copy_from_slice(b"00");
        block
    }

    fn archive(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in members {
            out.extend_from_slice(&header(name, data.len()));
            out.extend_from_slice(data);
            out.resize(out.len() + data.len().next_multiple_of(BLOCK) - data.len(), 0);
        }
        out.resize(out.len() + 2 * BLOCK, 0);
        out
    }

    #[test]
    fn accepts_a_single_boot_image_unchanged() {
        let image = vec![0x5a; BOOT_SIZE];
        let members = entries(&image).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].1, image);
    }

    #[test]
    fn parses_tar_members_and_ignores_directories() {
        let a = vec![1u8; 7];
        let b = vec![2u8; 1030];
        let tar = archive(&[("v1.0.4.boot.bin", &a), ("v1.0.5.boot.bin", &b)]);
        let members = entries(&tar).unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].0, "v1.0.4.boot.bin");
        assert_eq!(members[0].1, a);
        assert_eq!(members[1].0, "v1.0.5.boot.bin");
        assert_eq!(members[1].1, b);
    }

    #[test]
    fn rejects_garbage_and_truncated_tar() {
        assert!(entries(&[0u8; 513]).is_err());
        let mut tar = archive(&[("a.bin", &[1u8; 20])]);
        tar.truncate(BLOCK + 8);
        assert!(entries(&tar).is_err());
    }
}
