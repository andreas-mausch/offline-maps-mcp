use crate::poi::{Value, fields, signed};
use anyhow::{Result, ensure};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::{collections::HashMap, ops::Range};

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
const VARINT_PAYLOAD_BITS: u32 = 7;

#[derive(Default)]
pub struct NameIndex {
    buckets: Vec<(String, Vec<Range<usize>>)>,
}

impl NameIndex {
    pub fn candidates(&self, query: &str) -> Vec<usize> {
        let mut ids = Vec::new();
        for (prefix, streets) in &self.buckets {
            if query
                .split_whitespace()
                .any(|word| word.starts_with(prefix) || prefix.starts_with(word))
            {
                ids.extend(streets.iter().flat_map(Clone::clone));
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

fn index_buckets(
    table: &[u8],
    prefix: &str,
    depth: usize,
    visit: &mut impl FnMut(String, usize) -> Result<()>,
) -> Result<()> {
    const KEY: u64 = 3;
    const OFFSET: u64 = 4;
    const CHILD: u64 = 5;
    ensure!(depth < 64, "address name index is too deep");
    let mut key = String::new();
    for field in crate::poi::fields_with_fixed_offset(table, Some(OFFSET)) {
        match field? {
            (KEY, Value::Bytes(s)) => key = format!("{prefix}{}", std::str::from_utf8(s)?),
            (OFFSET, Value::Bytes(s)) => visit(
                key.to_lowercase(),
                u32::from_be_bytes(s.try_into()?) as usize,
            )?,
            (CHILD, Value::Bytes(s)) => index_buckets(s, &key, depth + 1, visit)?,
            _ => {}
        }
    }
    Ok(())
}

fn read_names(
    section: &[u8],
    streets: &HashMap<usize, Range<usize>>,
    index: &mut NameIndex,
) -> Result<()> {
    const NAME_INDEX: u64 = 7;
    const TABLE: u64 = 4;
    const ATOM: u64 = 4;
    const OBJECT_TYPE: u64 = 3;
    const STREET_TYPE: u64 = 4;
    const STREET_OFFSET: u64 = 5;
    for field in fields(section) {
        let (NAME_INDEX, Value::Bytes(names)) = field? else {
            continue;
        };
        for field in fields(names) {
            let (TABLE, Value::Bytes(table)) = field? else {
                continue;
            };
            let base = table.as_ptr() as usize - section.as_ptr() as usize;
            index_buckets(table, "", 0, &mut |key, offset| {
                let absolute = base
                    .checked_add(offset)
                    .ok_or_else(|| anyhow::anyhow!("address bucket offset overflow"))?;
                let mut raw = section
                    .get(absolute..)
                    .ok_or_else(|| anyhow::anyhow!("address bucket outside section"))?;
                let size = usize::try_from(crate::obf::varint(&mut raw)?)?;
                let bucket = raw
                    .get(..size)
                    .ok_or_else(|| anyhow::anyhow!("truncated address bucket"))?;
                let mut ranges = Vec::new();
                for field in fields(bucket) {
                    let (ATOM, Value::Bytes(atom)) = field? else {
                        continue;
                    };
                    let mut kind = 0;
                    for field in fields(atom) {
                        match field? {
                            (OBJECT_TYPE, Value::Number(n)) => kind = n,
                            (STREET_OFFSET, Value::Number(n)) if kind == STREET_TYPE => {
                                if let Some(range) = absolute
                                    .checked_sub(usize::try_from(n)?)
                                    .and_then(|p| streets.get(&p))
                                {
                                    ranges.push(range.clone());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if !ranges.is_empty() {
                    index.buckets.push((key, ranges));
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

pub struct Address {
    pub label: String,
    pub city: Arc<str>,
    pub postcode: String,
    pub lat: f64,
    pub lon: f64,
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
    while let Some((field, value)) = next(input, offset + size, false)? {
        let Field::Block(pos, len) = value else {
            continue;
        };
        if field == field::INDEX_CITY_GROUP {
            let mut cities = Vec::new();
            let mut blocks = Vec::new();
            while let Some((field, value)) = next(input, pos + len, false)? {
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
                while let Some((field, value)) = next(input, start + size, false)? {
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

pub fn read(bytes: &[u8], result: &mut Vec<Address>, index: &mut NameIndex) -> Result<()> {
    let mut streets = HashMap::new();
    for field in fields(bytes) {
        let (field::INDEX_CITY_GROUP, Value::Bytes(group)) = field? else {
            continue;
        };
        let mut cities = Vec::new();
        let mut blocks = Vec::new();
        for field in fields(group) {
            match field? {
                (field::GROUP_CITY, Value::Bytes(city)) => cities.push(city),
                (field::GROUP_CITY_BLOCK, Value::Bytes(block)) => blocks.push(block),
                _ => {}
            }
        }
        ensure!(
            cities.len() == blocks.len(),
            "address cities and blocks do not match"
        );
        for (city, block) in cities.into_iter().zip(blocks) {
            let (name, x, y) = read_city(city)?;
            for field in fields(block) {
                if let (field::BLOCK_STREET, Value::Bytes(street)) = field? {
                    let start = result.len();
                    read_street(street, &name, x, y, result)?;
                    if start != result.len() {
                        let length_bytes = (usize::BITS - street.len().leading_zeros())
                            .max(1)
                            .div_ceil(VARINT_PAYLOAD_BITS);
                        let offset = street.as_ptr() as usize
                            - bytes.as_ptr() as usize
                            - length_bytes as usize;
                        streets.insert(offset, start..result.len());
                    }
                }
            }
        }
    }
    read_names(bytes, &streets, index)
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
                label: format!("{street} {number}"),
                city: city.clone(),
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
