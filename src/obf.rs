use anyhow::{Result, ensure};
use std::io::{Read, Seek, SeekFrom};

pub(crate) fn varint(input: &mut impl Read) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let [byte] = fixed::<1>(input)?;
        ensure!(shift != 63 || byte <= 1, "varint overflow");
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    anyhow::bail!("unterminated varint")
}

fn fixed<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub type Section = (u64, u64, u64);

#[derive(Debug, PartialEq, Eq)]
pub struct Directory {
    pub version: u64,
    pub created_ms: Option<u64>,
    pub sections: Vec<Section>,
}

/// Read the top-level OBF directory without loading the section payloads.
pub fn inspect(mut input: impl Read + Seek) -> Result<Directory> {
    let end = input.seek(SeekFrom::End(0))?;
    input.rewind()?;
    ensure!(varint(&mut input)? == 8, "missing OBF version");
    let version = varint(&mut input)?;
    let mut sections = Vec::new();
    let mut created_ms = None;
    while input.stream_position()? < end {
        let tag = varint(&mut input)?;
        let field = tag >> 3;
        ensure!(field != 0, "invalid field number");
        if field == 32 {
            ensure!(
                tag & 7 == 0 && varint(&mut input)? == version,
                "invalid OBF version confirmation"
            );
            ensure!(
                input.stream_position()? == end,
                "trailing data after OBF confirmation"
            );
            return Ok(Directory {
                version,
                created_ms,
                sections,
            });
        }
        let size = match tag & 7 {
            0 => {
                let value = varint(&mut input)?;
                if field == 18 {
                    created_ms = Some(value);
                }
                continue;
            }
            1 => 8,
            2 => varint(&mut input)?,
            5 => 4,
            6 => {
                let high = u32::from_be_bytes(fixed(&mut input)?);
                if high & 0x8000_0000 != 0 {
                    (u64::from(high & 0x7fff_ffff) << 32)
                        | u64::from(u32::from_be_bytes(fixed(&mut input)?))
                } else {
                    u64::from(high)
                }
            }
            _ => anyhow::bail!("unsupported OBF wire type"),
        };
        let offset = input.stream_position()?;
        ensure!(size <= end - offset, "truncated OBF section");
        if tag & 7 == 6 {
            sections.push((field, offset, size));
        }
        input.seek(SeekFrom::Start(offset + size))?;
    }
    anyhow::bail!("missing OBF version confirmation")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn indexes_payload_without_decoding_it() {
        assert_eq!(
            inspect(Cursor::new([8, 2, 54, 0, 0, 0, 1, 255, 128, 2, 2])).unwrap(),
            Directory {
                version: 2,
                created_ms: None,
                sections: vec![(6, 7, 1)]
            }
        );
    }

    #[test]
    fn reads_optional_creation_timestamp() {
        let directory = inspect(Cursor::new([8, 2, 144, 1, 232, 7, 128, 2, 2])).unwrap();
        assert_eq!(directory.created_ms, Some(1000));
    }

    #[test]
    fn rejects_incomplete_and_inconsistent_files() {
        for bytes in [
            &[][..],
            &[8, 2],
            &[8, 2, 128, 2, 1],
            &[8, 2, 54, 0, 0, 0, 5],
            &[8, 2, 128, 2, 2, 0],
        ] {
            assert!(inspect(Cursor::new(bytes)).is_err(), "{bytes:?}");
        }
    }
}
