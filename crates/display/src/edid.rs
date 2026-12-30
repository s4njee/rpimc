//! What the TV says it can show, from the EDID the kernel read over HDMI.

use std::path::Path;

/// Whether the TV on `connector` takes HDR10: PQ and BT.2020 both offered.
/// Some Samsung TVs list PQ but leave BT.2020 out until HDMI UHD Color is on
/// for that input; mpv then sends HDR frames without marking them as HDR.
/// None when the EDID can't be read.
pub fn tv_takes_hdr(connector: &str) -> Option<bool> {
    tv_takes_hdr_in(Path::new("/sys/class/drm"), connector)
}

fn tv_takes_hdr_in(sysfs: &Path, connector: &str) -> Option<bool> {
    let suffix = format!("-{connector}");
    let dir = std::fs::read_dir(sysfs).ok()?.flatten().find(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("card") && name.ends_with(&suffix)
    })?;
    let edid = std::fs::read(dir.path().join("edid")).ok()?;
    (edid.len() >= 128).then(|| hdr10(&edid))
}

fn hdr10(edid: &[u8]) -> bool {
    let (mut pq, mut bt2020) = (false, false);
    // CTA-861 extension blocks hold the data blocks that say so.
    for block in edid
        .as_chunks::<128>()
        .0
        .iter()
        .skip(1)
        .filter(|block| block[0] == 0x02)
    {
        let end = usize::from(block[2]).min(127);
        let mut at = 4;
        while at < end {
            let (tag, len) = (block[at] >> 5, usize::from(block[at] & 0x1f));
            let Some(data) = block.get(at + 1..(at + 1 + len).min(end)) else {
                break;
            };
            match (tag, data) {
                // Colorimetry: BT.2020 YCC or RGB.
                (7, [5, colours, ..]) => bt2020 |= colours & 0b1100_0000 != 0,
                // HDR static metadata: SMPTE ST 2084 (PQ).
                (7, [6, curves, ..]) => pq |= curves & 0b100 != 0,
                _ => {}
            }
            at += 1 + len;
        }
    }
    pq && bt2020
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An EDID with one CTA block holding `data`.
    fn edid(data: &[u8]) -> Vec<u8> {
        let mut edid = vec![0; 256];
        edid[126] = 1;
        edid[128] = 0x02;
        edid[129] = 3;
        edid[130] = 4 + data.len() as u8;
        edid[132..132 + data.len()].copy_from_slice(data);
        edid
    }

    #[test]
    fn hdr10_needs_pq_and_bt2020() {
        const VIDEO: &[u8] = &[0x42, 97, 96];
        const BT2020: &[u8] = &[0xe3, 5, 0xc0, 0];
        const XVYCC: &[u8] = &[0xe3, 5, 0x03, 0];
        const PQ: &[u8] = &[0xe3, 6, 0x0d, 1];
        const SDR: &[u8] = &[0xe3, 6, 0x01, 1];
        assert!(hdr10(&edid(&[VIDEO, BT2020, PQ].concat())));
        assert!(!hdr10(&edid(&[VIDEO, PQ].concat())), "UHD Color off");
        assert!(!hdr10(&edid(&[XVYCC, PQ].concat())));
        assert!(!hdr10(&edid(&[BT2020, SDR].concat())));
        assert!(!hdr10(&edid(&[])));
        assert!(!hdr10(&[0; 128]));
        // A length running past the block must not panic.
        assert!(!hdr10(&edid(&[0xff])));
    }

    #[test]
    fn unreadable_is_unknown() {
        let dir = std::env::temp_dir().join(format!("rpimc-edid-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("card1-HDMI-A-1")).unwrap();
        assert_eq!(tv_takes_hdr_in(&dir, "HDMI-A-1"), None);
        // sysfs shows an empty file while no TV is connected.
        std::fs::write(dir.join("card1-HDMI-A-1/edid"), []).unwrap();
        assert_eq!(tv_takes_hdr_in(&dir, "HDMI-A-1"), None);
        std::fs::write(dir.join("card1-HDMI-A-1/edid"), edid(&[])).unwrap();
        assert_eq!(tv_takes_hdr_in(&dir, "HDMI-A-1"), Some(false));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
