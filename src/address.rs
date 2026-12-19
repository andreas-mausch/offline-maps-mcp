use crate::poi::{Value, fields, signed};
use anyhow::{Result, ensure};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;

// Field numbers in the OsmAnd OBF address schema.
mod field {
    pub const INDEX_CITY_GROUP: u64 = 6;
    pub const GROUP_CITY: u64 = 5;
    pub const GROUP_CITY_BLOCK: u64 = 7;
    pub const CITY_NAME: u64 = 2;
    pub const CITY_X: u64 = 5;
    pub const CITY_Y: u64 = 6;
    pub const BLOCK_STREET: u64 = 12;
    pub const STREET_NAME: u64 = 1;
    pub const STREET_X_DELTA: u64 = 3;
    pub const STREET_Y_DELTA: u64 = 4;
    pub const STREET_BUILDING: u64 = 12;
    pub const BUILDING_HOUSE_NUMBER: u64 = 1;
    pub const BUILDING_X_DELTA: u64 = 7;
    pub const BUILDING_Y_DELTA: u64 = 8;
    pub const BUILDING_POSTCODE: u64 = 14;
}

const CITY_COORDINATE_BITS: u32 = 31;
const ADDRESS_COORDINATE_BITS: u32 = 24;
const CITY_TO_ADDRESS_SHIFT: u32 = CITY_COORDINATE_BITS - ADDRESS_COORDINATE_BITS;
fn index_buckets(
    input: &mut (impl Read + Seek),
    end: u64,
    prefix: &str,
    depth: usize,
    visit: &mut impl FnMut(&mut dyn ReadSeek, String, u64) -> Result<()>,
) -> Result<()> {
    use crate::poi::{Field, bytes, next};
    const KEY: u64 = 3;
    const OFFSET: u64 = 4;
    const CHILD: u64 = 5;
    ensure!(depth < 64, "address name index is too deep");
    let mut key = String::new();
    while let Some((field, value)) = next(input, end, Some(OFFSET))? {
        match (field, value) {
            (KEY, Field::Block(_, size)) => {
                ensure!(size <= 4096, "address index key too long");
                key = format!("{prefix}{}", std::str::from_utf8(&bytes(input, size)?)?);
            }
            (OFFSET, Field::Number(offset)) => {
                let resume = input.stream_position()?;
                visit(input, key.to_lowercase(), offset)?;
                input.seek(SeekFrom::Start(resume))?;
            }
            (CHILD, Field::Block(pos, size)) => {
                index_buckets(input, pos + size, &key, depth + 1, visit)?
            }
            (_, Field::Block(pos, size)) => {
                input.seek(SeekFrom::Start(pos + size))?;
            }
            _ => {}
        }
    }
    Ok(())
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

pub struct Address {
    pub street: Arc<str>,
    pub house_number: String,
    pub obf_address_group: Arc<str>,
    pub postcode: String,
    pub lat: f64,
    pub lon: f64,
}

impl Address {
    pub fn label(&self) -> String {
        format!("{} {}", self.street, self.house_number)
    }
}

pub fn find_streets(
    input: &mut (impl Read + Seek),
    start: u64,
    size: u64,
    query: &str,
) -> Result<std::collections::BTreeMap<u64, u64>> {
    use crate::poi::{Field, next};
    let end = start + size;
    let mut streets = std::collections::BTreeMap::new();
    input.seek(SeekFrom::Start(start))?;
    while let Some((field, value)) = next(input, end, None)? {
        let Field::Block(pos, len) = value else {
            continue;
        };
        if field == 7 {
            while let Some((field, value)) = next(input, pos + len, None)? {
                let Field::Block(base, size) = value else {
                    continue;
                };
                if field == 4 {
                    index_buckets(
                        input,
                        base + size,
                        "",
                        0,
                        &mut |mut input, prefix, offset| {
                            if !query
                                .split_whitespace()
                                .any(|word| word.starts_with(&prefix) || prefix.starts_with(word))
                            {
                                return Ok(());
                            }
                            let bucket = base + offset;
                            let (body, size) = record_payload(&mut input, bucket, base..pos + len)?;
                            while let Some((field, value)) = next(&mut input, body + size, None)? {
                                let Field::Block(atom, size) = value else {
                                    continue;
                                };
                                if field != 4 {
                                    input.seek(SeekFrom::Start(atom + size))?;
                                    continue;
                                }
                                let mut kind = 0;
                                let mut street = None;
                                while let Some((field, value)) =
                                    next(&mut input, atom + size, None)?
                                {
                                    match (field, value) {
                                        (3, Field::Number(n)) => kind = n,
                                        (5, Field::Number(n)) if kind == 4 => {
                                            street = bucket.checked_sub(n)
                                        }
                                        (6, Field::Number(n)) => {
                                            if let Some(street) = street
                                                && let Some(city) = bucket.checked_sub(n)
                                                && (start..pos).contains(&street)
                                                && (start..pos).contains(&city)
                                            {
                                                streets.entry(street).or_insert(city);
                                            }
                                        }
                                        (_, Field::Block(pos, size)) => {
                                            input.seek(SeekFrom::Start(pos + size))?;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Ok(())
                        },
                    )?;
                }
                input.seek(SeekFrom::Start(base + size))?;
            }
        }
        input.seek(SeekFrom::Start(pos + len))?;
    }
    Ok(streets)
}

fn read_record(input: &mut (impl Read + Seek), offset: u64, bounds: Range<u64>) -> Result<Vec<u8>> {
    let (_, size) = record_payload(input, offset, bounds)?;
    crate::poi::bytes(input, size)
}

pub fn record_payload(
    input: &mut (impl Read + Seek),
    offset: u64,
    bounds: Range<u64>,
) -> Result<(u64, u64)> {
    ensure!(bounds.contains(&offset), "address record outside index");
    input.seek(SeekFrom::Start(offset))?;
    let size = crate::obf::varint(input)?;
    let pos = input.stream_position()?;
    ensure!(
        pos <= bounds.end && size <= bounds.end - pos,
        "truncated address record"
    );
    Ok((pos, size))
}

pub fn read_named_street(
    input: &mut (impl Read + Seek),
    street: u64,
    city: u64,
    bounds: Range<u64>,
) -> Result<Vec<Address>> {
    let (name, x, y) = read_city(&read_record(input, city, bounds.clone())?)?;
    let mut result = Vec::new();
    read_street(
        &read_record(input, street, bounds)?,
        &name,
        x,
        y,
        &mut result,
    )?;
    Ok(result)
}

/// Location of an OBF `StreetIndex` record and its computed address bounds.
pub struct StreetIndexRef {
    pub offset: u64,
    size: u64,
    city: Arc<str>,
    x: i64,
    y: i64,
    south: f64,
    north: f64,
    west: f64,
    east: f64,
}

impl StreetIndexRef {
    pub fn intersects(&self, area: &crate::poi::Area) -> bool {
        area.intersects_coordinates(self.south, self.north, self.west, self.east)
    }

    pub fn read(&self, input: &mut (impl Read + Seek)) -> Result<Vec<Address>> {
        input.seek(SeekFrom::Start(self.offset))?;
        let mut addresses = Vec::new();
        read_street(
            &crate::poi::bytes(input, self.size)?,
            &self.city,
            self.x,
            self.y,
            &mut addresses,
        )?;
        Ok(addresses)
    }
}

pub fn index_streets(
    input: &mut (impl Read + Seek),
    offset: u64,
    size: u64,
    result: &mut Vec<StreetIndexRef>,
) -> Result<()> {
    use crate::poi::{Field, bytes, next};
    input.seek(SeekFrom::Start(offset))?;
    while let Some((field, value)) = next(input, offset + size, None)? {
        let Field::Block(pos, len) = value else {
            continue;
        };
        if field == field::INDEX_CITY_GROUP {
            let mut cities = Vec::new();
            let mut blocks = Vec::new();
            while let Some((field, value)) = next(input, pos + len, None)? {
                let Field::Block(start, size) = value else {
                    continue;
                };
                match field {
                    field::GROUP_CITY => cities.push(read_city(&bytes(input, size)?)?),
                    field::GROUP_CITY_BLOCK => blocks.push((start, size)),
                    _ => {}
                }
                input.seek(SeekFrom::Start(start + size))?;
            }
            ensure!(
                cities.len() == blocks.len(),
                "address cities and blocks do not match"
            );
            for ((city, x, y), (start, size)) in cities.into_iter().zip(blocks) {
                input.seek(SeekFrom::Start(start))?;
                while let Some((field, value)) = next(input, start + size, None)? {
                    let Field::Block(offset, size) = value else {
                        continue;
                    };
                    if field == field::BLOCK_STREET {
                        let mut addresses = Vec::new();
                        read_street(&bytes(input, size)?, &city, x, y, &mut addresses)?;
                        if let Some(first) = addresses.first() {
                            let mut block = StreetIndexRef {
                                offset,
                                size,
                                city: city.clone(),
                                x,
                                y,
                                south: first.lat,
                                north: first.lat,
                                west: first.lon,
                                east: first.lon,
                            };
                            for a in &addresses {
                                block.south = block.south.min(a.lat);
                                block.north = block.north.max(a.lat);
                                block.west = block.west.min(a.lon);
                                block.east = block.east.max(a.lon);
                            }
                            result.push(block);
                        }
                    }
                    input.seek(SeekFrom::Start(offset + size))?;
                }
            }
        }
        input.seek(SeekFrom::Start(pos + len))?;
    }
    Ok(())
}

fn read_city(city: &[u8]) -> Result<(Arc<str>, i64, i64)> {
    let (mut name, mut x, mut y) = ("", 0, 0);
    for field in fields(city) {
        match field? {
            (field::CITY_NAME, Value::Bytes(s)) => name = std::str::from_utf8(s)?,
            (field::CITY_X, Value::Number(n)) => {
                x = i64::from(u32::try_from(n)? >> CITY_TO_ADDRESS_SHIFT)
            }
            (field::CITY_Y, Value::Number(n)) => {
                y = i64::from(u32::try_from(n)? >> CITY_TO_ADDRESS_SHIFT)
            }
            _ => {}
        }
    }
    Ok((name.into(), x, y))
}

fn read_street(
    bytes: &[u8],
    city: &Arc<str>,
    base_x: i64,
    base_y: i64,
    result: &mut Vec<Address>,
) -> Result<()> {
    let (mut street, mut x, mut y) = ("", base_x, base_y);
    for field in fields(bytes) {
        match field? {
            (field::STREET_NAME, Value::Bytes(s)) => street = std::str::from_utf8(s)?,
            (field::STREET_X_DELTA, Value::Number(n)) => x = base_x + signed(n)?,
            (field::STREET_Y_DELTA, Value::Number(n)) => y = base_y + signed(n)?,
            _ => {}
        }
    }
    let street: Arc<str> = street.into();
    for field in fields(bytes) {
        let (field::STREET_BUILDING, Value::Bytes(building)) = field? else {
            continue;
        };
        let (mut number, mut postcode, mut bx, mut by) = ("", "", None, None);
        for field in fields(building) {
            match field? {
                (field::BUILDING_HOUSE_NUMBER, Value::Bytes(s)) => number = std::str::from_utf8(s)?,
                (field::BUILDING_X_DELTA, Value::Number(n)) => bx = Some(x + signed(n)?),
                (field::BUILDING_Y_DELTA, Value::Number(n)) => by = Some(y + signed(n)?),
                (field::BUILDING_POSTCODE, Value::Bytes(s)) => postcode = std::str::from_utf8(s)?,
                _ => {}
            }
        }
        if let (Some(bx), Some(by)) = (bx, by)
            && !street.is_empty()
            && !number.is_empty()
        {
            let scale = f64::from(1 << ADDRESS_COORDINATE_BITS);
            result.push(Address {
                street: street.clone(),
                house_number: number.into(),
                obf_address_group: city.clone(),
                postcode: postcode.into(),
                lon: bx as f64 / scale * 360.0 - 180.0,
                lat: (std::f64::consts::PI * (1.0 - 2.0 * by as f64 / scale))
                    .sinh()
                    .atan()
                    .to_degrees(),
            });
        }
    }
    Ok(())
}
