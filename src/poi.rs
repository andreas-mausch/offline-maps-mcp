use anyhow::{Result, ensure};

pub(crate) enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

pub(crate) fn fields(bytes: &[u8]) -> impl Iterator<Item = Result<(u64, Value<'_>)>> {
    fields_with_fixed_offset(bytes, None)
}

pub(crate) fn fields_with_fixed_offset(
    mut bytes: &[u8],
    offset_field: Option<u64>,
) -> impl Iterator<Item = Result<(u64, Value<'_>)>> {
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let result = (|| {
            let tag = crate::obf::varint(&mut bytes)?;
            ensure!(tag >> 3 != 0, "invalid field number");
            let size = match tag & 7 {
                0 => return Ok((tag >> 3, Value::Number(crate::obf::varint(&mut bytes)?))),
                1 => 8,
                2 => crate::obf::varint(&mut bytes)?,
                5 => 4,
                6 if offset_field == Some(tag >> 3) => 4,
                6 => {
                    let (prefix, rest) = bytes
                        .split_first_chunk::<4>()
                        .ok_or_else(|| anyhow::anyhow!("missing OBF length"))?;
                    bytes = rest;
                    let high = u32::from_be_bytes(*prefix);
                    if high & 0x8000_0000 == 0 {
                        u64::from(high)
                    } else {
                        let (low, rest) = bytes
                            .split_first_chunk::<4>()
                            .ok_or_else(|| anyhow::anyhow!("missing OBF length"))?;
                        bytes = rest;
                        (u64::from(high & 0x7fff_ffff) << 32) | u64::from(u32::from_be_bytes(*low))
                    }
                }
                _ => anyhow::bail!("unsupported wire type"),
            };
            ensure!(size <= bytes.len() as u64, "truncated field");
            let (value, rest) = bytes.split_at(size as usize);
            bytes = rest;
            Ok((tag >> 3, Value::Bytes(value)))
        })();
        if result.is_err() {
            bytes = &[];
        }
        Some(result)
    })
}

#[derive(Debug)]
pub struct Poi {
    pub articles: Vec<(String, String)>,
    pub name: String,
    pub categories: Vec<(String, String)>,
    pub lat: f64,
    pub lon: f64,
}

pub(crate) fn signed(n: u64) -> Result<i64> {
    let n = u32::try_from(n)?;
    Ok(i64::from(n >> 1) ^ -i64::from(n & 1))
}

pub fn read(bytes: &[u8], result: &mut Vec<Poi>) -> Result<()> {
    let mut categories = Vec::new();
    let mut text_types = Vec::new();
    for field in fields(bytes) {
        match field? {
            (3, Value::Bytes(table)) => {
                let mut name = "";
                let mut subtypes = Vec::new();
                for field in fields(table) {
                    match field? {
                        (1, Value::Bytes(s)) => name = std::str::from_utf8(s)?,
                        (3, Value::Bytes(s)) => subtypes.push(std::str::from_utf8(s)?),
                        _ => {}
                    }
                }
                categories.push((name, subtypes));
            }
            (5, Value::Bytes(table)) => {
                for field in fields(table) {
                    if let (4, Value::Bytes(entry)) = field? {
                        let mut name = "";
                        for field in fields(entry) {
                            if let (1, Value::Bytes(value)) = field? {
                                name = std::str::from_utf8(value)?;
                            }
                        }
                        text_types.push(name);
                    }
                }
            }
            (9, Value::Bytes(tile)) => tile_points(tile, &categories, &text_types, result)?,
            _ => {}
        }
    }
    Ok(())
}

fn tile_points(
    tile: &[u8],
    categories: &[(&str, Vec<&str>)],
    text_types: &[&str],
    result: &mut Vec<Poi>,
) -> Result<()> {
    let (mut zoom, mut x, mut y) = (0, 0, 0);
    for field in fields(tile) {
        match field? {
            (1, Value::Number(n)) => zoom = n,
            (2, Value::Number(n)) => x = n,
            (3, Value::Number(n)) => y = n,
            (5, Value::Bytes(point)) => {
                ensure!(
                    zoom <= 24 && x < 1 << zoom && y < 1 << zoom,
                    "invalid POI tile"
                );
                let (mut dx, mut dy, mut name) = (None, None, "");
                let mut types = Vec::new();
                let mut text_keys = std::collections::VecDeque::new();
                let mut articles = Vec::new();
                for field in fields(point) {
                    match field? {
                        (2, Value::Number(n)) => dx = Some(signed(n)?),
                        (3, Value::Number(n)) => dy = Some(signed(n)?),
                        (4, Value::Number(n)) => {
                            if let Some((category, subtypes)) = categories.get((n & 127) as usize)
                                && let Some(subtype) = subtypes.get(usize::try_from(n >> 7)?)
                            {
                                types.push((category.to_string(), subtype.to_string()));
                            }
                        }
                        (6, Value::Bytes(s)) => name = std::str::from_utf8(s)?,
                        (14, Value::Number(id)) => {
                            let mask = if id & 1 == 0 { 31 } else { 32767 };
                            text_keys
                                .push_back(text_types.get(((id >> 1) & mask) as usize).copied());
                        }
                        (15, Value::Bytes(s)) => match text_keys.pop_front().flatten() {
                            Some("name") => name = std::str::from_utf8(s)?,
                            Some(key) if key == "content" || key.starts_with("content:") => {
                                articles.push((
                                    key.strip_prefix("content:").unwrap_or("en").into(),
                                    std::str::from_utf8(s)?.into(),
                                ));
                            }
                            _ => {}
                        },
                        _ => {}
                    }
                }
                if let (Some(dx), Some(dy)) = (dx, dy)
                    && !types.is_empty()
                {
                    let scale = f64::from(1 << 24);
                    let x = ((x << (24 - zoom)) as i64 + dx) as f64 / scale;
                    let y = ((y << (24 - zoom)) as i64 + dy) as f64 / scale;
                    ensure!(
                        (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y),
                        "invalid POI position"
                    );
                    result.push(Poi {
                        name: name.to_owned(),
                        articles,
                        categories: types,
                        lon: x * 360.0 - 180.0,
                        lat: (std::f64::consts::PI * (1.0 - 2.0 * y))
                            .sinh()
                            .atan()
                            .to_degrees(),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(())
}
