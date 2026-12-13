use anyhow::{Result, ensure};
use std::io::{Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::sync::Arc;

pub type TileCache = crate::cache::Cache<(usize, u64), crate::MapBlock>;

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
    pub junction_ref: Option<String>,
    pub categories: Vec<(String, String)>,
    pub lat: f64,
    pub lon: f64,
}

fn tile_heap_bytes(tile: &Vec<Poi>) -> usize {
    tile.capacity() * size_of::<Poi>()
        + tile
            .iter()
            .map(|p| {
                fn strings(items: &Vec<(String, String)>) -> usize {
                    items.capacity() * size_of::<(String, String)>()
                        + items
                            .iter()
                            .map(|(a, b)| a.capacity() + b.capacity())
                            .sum::<usize>()
                }
                p.name.capacity()
                    + p.junction_ref.as_ref().map_or(0, String::capacity)
                    + strings(&p.articles)
                    + strings(&p.categories)
            })
            .sum::<usize>()
}

pub(crate) fn signed(n: u64) -> Result<i64> {
    let n = u32::try_from(n)?;
    Ok(i64::from(n >> 1) ^ -i64::from(n & 1))
}

#[derive(Default)]
struct Tables {
    categories: Vec<Vec<u8>>,
    text_types: Vec<Vec<u8>>,
}

impl Tables {
    fn decode(&self, tile: &[u8]) -> Result<Vec<Poi>> {
        let mut categories = Vec::new();
        let mut text_types = Vec::new();
        for table in &self.categories {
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
        for table in &self.text_types {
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
        let mut result = Vec::new();
        tile_points(tile, &categories, &text_types, &mut result)?;
        Ok(result)
    }
}

pub(crate) enum Field {
    Number(u64),
    Block(u64, u64),
}

fn fixed_length(input: &mut impl Read) -> Result<u64> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    let high = u32::from_be_bytes(bytes);
    if high & 0x8000_0000 == 0 {
        return Ok(high.into());
    }
    input.read_exact(&mut bytes)?;
    Ok((u64::from(high & 0x7fff_ffff) << 32) | u64::from(u32::from_be_bytes(bytes)))
}

pub(crate) fn next(
    input: &mut (impl Read + Seek),
    end: u64,
    offset_field: Option<u64>,
) -> Result<Option<(u64, Field)>> {
    if input.stream_position()? == end {
        return Ok(None);
    }
    let tag = crate::obf::varint(input)?;
    ensure!(tag >> 3 != 0, "invalid POI field number");
    let wire = tag & 7;
    let offset = offset_field == Some(tag >> 3) && wire == 6;
    let size = match wire {
        0 => crate::obf::varint(input)?,
        1 => 8,
        2 => crate::obf::varint(input)?,
        5 => 4,
        6 if offset && offset_field != Some(14) => {
            let mut raw = [0; 4];
            input.read_exact(&mut raw)?;
            u64::from(u32::from_be_bytes(raw))
        }
        6 => fixed_length(input)?,
        _ => anyhow::bail!("unsupported POI wire type"),
    };
    let pos = input.stream_position()?;
    ensure!(
        pos <= end && (wire == 0 || offset || size <= end - pos),
        "truncated POI field"
    );
    Ok(Some((
        tag >> 3,
        if wire == 0 || offset {
            Field::Number(size)
        } else {
            Field::Block(pos, size)
        },
    )))
}

pub(crate) fn bytes(input: &mut impl Read, size: u64) -> Result<Vec<u8>> {
    const MAX_RECORD_BYTES: u64 = 16 * 1024 * 1024;
    ensure!(
        size <= MAX_RECORD_BYTES,
        "OBF record exceeds the 16 MiB read limit"
    );
    let mut result = Vec::new();
    input.take(size).read_to_end(&mut result)?;
    ensure!(result.len() as u64 == size, "truncated POI block");
    Ok(result)
}

#[test]
fn oversized_record_is_rejected_before_reading() {
    let mut input = std::io::Cursor::new([42]);
    let error = bytes(&mut input, 16 * 1024 * 1024 + 1).unwrap_err();
    assert!(error.to_string().contains("read limit"));
    assert_eq!(input.position(), 0);
}

pub struct Area {
    lat: f64,
    angular: f64,
    north: f64,
    south: f64,
    lon: f64,
    span: f64,
}

impl Area {
    pub fn around(lat: f64, lon: f64, radius: f64) -> Self {
        let angular = (radius / crate::EARTH_RADIUS_M).to_degrees() + 1e-9;
        let max_lat = lat.abs() + angular;
        let span = if max_lat >= 90.0 {
            180.0
        } else {
            (angular / max_lat.to_radians().cos()).min(180.0)
        };
        Self {
            lat,
            angular,
            north: mercator_y(lat + angular),
            south: mercator_y(lat - angular),
            lon,
            span,
        }
    }

    pub fn intersects_coordinates(&self, south: f64, north: f64, west: f64, east: f64) -> bool {
        south <= self.lat + self.angular
            && north >= self.lat - self.angular
            && [-360.0, 0.0, 360.0].iter().any(|shift| {
                west + shift <= self.lon + self.span && east + shift >= self.lon - self.span
            })
    }

    fn intersects(&self, x: i64, y: i64, zoom: u32) -> bool {
        let scale = (1_u64 << zoom) as f64;
        if y as f64 / scale > self.south || (y + 1) as f64 / scale < self.north {
            return false;
        }
        let west = 360.0 * x as f64 / scale - 180.0;
        let east = 360.0 * (x + 1) as f64 / scale - 180.0;
        [-360.0, 0.0, 360.0].iter().any(|shift| {
            west + shift <= self.lon + self.span && east + shift >= self.lon - self.span
        })
    }
}

fn mercator_y(lat: f64) -> f64 {
    if lat >= 90.0 {
        return f64::NEG_INFINITY;
    }
    if lat <= -90.0 {
        return f64::INFINITY;
    }
    (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0
}

#[cfg(test)]
#[test]
fn geographic_bounds_wrap_at_the_antimeridian() {
    let area = Area::around(0.0, 179.9999, 100.0);
    assert!(area.intersects_coordinates(0.0, 0.0, -179.9999, -179.9999));
    assert!(!area.intersects_coordinates(0.0, 0.0, 0.0, 0.0));
}

#[cfg(test)]
#[test]
fn local_query_skips_invalid_data_in_an_unrelated_box() {
    use std::io::Cursor;

    let section = [
        54, 0, 0, 0, 11, // box, zoom 2, x 0, y 0
        8, 2, 16, 0, 24, 0, 118, 0, 0, 0, 17, // data offset
        78, 0, 0, 0, 1, 255, // invalid tile
    ];
    let visit_area = |lon| {
        let area = Area::around(75.0, lon, 100.0);
        visit(
            Cursor::new(section),
            0,
            section.len() as u64,
            Selection::Area(&area),
            None,
            |_| panic!("invalid tile should never reach the visitor"),
        )
    };
    assert_eq!(visit_area(135.0).unwrap(), ControlFlow::Continue(()));
    assert!(visit_area(-135.0).is_err());
}

fn select(
    input: &mut (impl Read + Seek),
    end: u64,
    parent: (i64, i64, u32),
    area: &Area,
    offsets: &mut Vec<u64>,
    depth: u32,
) -> Result<()> {
    ensure!(depth <= 32, "POI tree too deep");
    let (px, py, pzoom) = parent;
    let (mut dz, mut dx, mut dy) = (0, 0, 0);
    while let Some((field, value)) = next(input, end, Some(14))? {
        match (field, value) {
            (1, Field::Number(n)) => {
                dz = u32::try_from(n)?;
                ensure!(dz <= 31 - pzoom, "invalid POI box zoom");
            }
            (2, Field::Number(n)) => dx = signed(n)?,
            (3, Field::Number(n)) => {
                dy = signed(n)?;
                if !area.intersects((px << dz) + dx, (py << dz) + dy, pzoom + dz) {
                    break;
                }
            }
            (10, Field::Block(pos, size)) => {
                select(
                    input,
                    pos + size,
                    ((px << dz) + dx, (py << dz) + dy, pzoom + dz),
                    area,
                    offsets,
                    depth + 1,
                )?;
                input.seek(SeekFrom::Start(pos + size))?;
            }
            (14, Field::Number(offset)) => offsets.push(offset),
            (_, Field::Block(pos, size)) => {
                input.seek(SeekFrom::Start(pos + size))?;
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub enum Selection<'a> {
    All,
    Area(&'a Area),
    NamePrefix(&'a str),
}

pub fn name_tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

// IndexedStringTable stores key fragments followed by a record offset or subtree.
fn name_table(
    table: &[u8],
    parent: &str,
    needle: &str,
    offsets: &mut Vec<u64>,
    depth: usize,
) -> Result<()> {
    ensure!(depth < 64, "POI name table nested too deeply");
    let mut key = String::new();
    for field in fields_with_fixed_offset(table, Some(4)) {
        match field? {
            (3, Value::Bytes(fragment)) => {
                key = format!("{parent}{}", std::str::from_utf8(fragment)?);
            }
            (4, Value::Bytes(offset)) if !key.is_empty() => {
                if key.starts_with(needle) || needle.starts_with(&key) {
                    offsets.push(u32::from_be_bytes(offset.try_into()?).into());
                }
            }
            (5, Value::Bytes(child)) if key.starts_with(needle) || needle.starts_with(&key) => {
                name_table(child, &key, needle, offsets, depth + 1)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn select_name(
    input: &mut (impl Read + Seek),
    end: u64,
    needle: &str,
    offsets: &mut Vec<u64>,
) -> Result<()> {
    let mut table = None;
    while let Some((field, value)) = next(input, end, None)? {
        let Field::Block(pos, size) = value else {
            continue;
        };
        if field == 3 {
            let mut records = Vec::new();
            name_table(&bytes(input, size)?, "", needle, &mut records, 0)?;
            table = Some((pos, records));
        } else if field == 5 {
            if let Some((base, mut records)) = table {
                records.sort_unstable();
                records.dedup();
                for offset in records {
                    let record = base + offset;
                    ensure!(
                        record >= pos && record < end,
                        "invalid POI name record offset"
                    );
                    input.seek(SeekFrom::Start(record))?;
                    let size = crate::obf::varint(input)?;
                    ensure!(
                        size <= end.saturating_sub(input.stream_position()?),
                        "invalid POI name record length"
                    );
                    for field in fields(&bytes(input, size)?) {
                        if let (3, Value::Bytes(atom)) = field? {
                            // Ignore suffix masks here: checking decoded names below
                            // is sufficient and may only add candidate blocks.
                            for field in fields_with_fixed_offset(atom, Some(14)) {
                                if let (14, Value::Bytes(shift)) = field? {
                                    offsets.push(u32::from_be_bytes(shift.try_into()?).into());
                                }
                            }
                        }
                    }
                }
            }
            break;
        }
        input.seek(SeekFrom::Start(pos + size))?;
    }
    Ok(())
}

pub fn visit(
    mut input: impl Read + Seek,
    start: u64,
    size: u64,
    selection: Selection<'_>,
    cache: Option<(&TileCache, usize)>,
    mut visit: impl FnMut(&[Poi]) -> ControlFlow<()>,
) -> Result<ControlFlow<()>> {
    let end = start + size;
    input.seek(SeekFrom::Start(start))?;
    let mut tables = Tables::default();
    let mut offsets = Vec::new();
    while let Some((field, value)) = next(&mut input, end, None)? {
        let Field::Block(pos, size) = value else {
            continue;
        };
        match field {
            3 => tables.categories.push(bytes(&mut input, size)?),
            5 => tables.text_types.push(bytes(&mut input, size)?),
            6 => {
                if let Selection::Area(area) = selection {
                    select(&mut input, pos + size, (0, 0, 0), area, &mut offsets, 0)?;
                }
            }
            4 => {
                if let Selection::NamePrefix(needle) = selection {
                    select_name(&mut input, pos + size, needle, &mut offsets)?;
                }
            }
            9 if !matches!(selection, Selection::All) => {
                offsets.sort_unstable();
                offsets.dedup();
                for offset in offsets {
                    ensure!(
                        offset < end - start && start + offset < end,
                        "invalid POI data offset"
                    );
                    let key = cache.map(|(_, map)| (map, start + offset));
                    if let Some((cache, key)) = cache.zip(key).map(|((cache, _), key)| (cache, key))
                        && let Some(tile) = cache.get(&key)
                    {
                        let crate::MapBlock::Poi(tile) = &*tile else {
                            unreachable!()
                        };
                        if visit(tile).is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                        continue;
                    }
                    input.seek(SeekFrom::Start(start + offset))?;
                    let size = fixed_length(&mut input)?;
                    let data = input.stream_position()?;
                    ensure!(
                        data >= pos && data <= end && size <= end - data,
                        "invalid POI tile length"
                    );
                    let tile = tables.decode(&bytes(&mut input, size)?)?;
                    let weight = tile_heap_bytes(&tile);
                    let block = Arc::new(crate::MapBlock::Poi(tile));
                    if let (Some((cache, _)), Some(key)) = (cache, key) {
                        cache.insert(key, Arc::clone(&block), weight);
                    }
                    let crate::MapBlock::Poi(tile) = &*block else {
                        unreachable!()
                    };
                    if visit(tile).is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                break;
            }
            9 if visit(&tables.decode(&bytes(&mut input, size)?)?).is_break() => {
                return Ok(ControlFlow::Break(()));
            }
            _ => {}
        }
        input.seek(SeekFrom::Start(pos + size))?;
    }
    Ok(ControlFlow::Continue(()))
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
                let mut reference = None;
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
                            Some("ref") => reference = Some(std::str::from_utf8(s)?),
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
                        junction_ref: types
                            .iter()
                            .any(|(_, subtype)| subtype == "motorway_junction")
                            .then_some(reference)
                            .flatten()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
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
