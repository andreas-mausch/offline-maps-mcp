use crate::poi::{Value, fields, signed};
use anyhow::{Result, ensure};
use std::sync::Arc;
use std::{collections::HashMap, ops::Range};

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

impl Address {
    pub fn display(&self) -> String {
        format!(
            "{}, {} {} ({:.6}, {:.6})",
            self.label, self.postcode, self.city, self.lat, self.lon
        )
    }
}

pub fn read(bytes: &[u8], result: &mut Vec<Address>, index: &mut NameIndex) -> Result<()> {
    let mut streets = HashMap::new();
    for field in fields(bytes) {
        let (6, Value::Bytes(group)) = field? else {
            continue;
        };
        let mut cities = Vec::new();
        let mut blocks = Vec::new();
        for field in fields(group) {
            match field? {
                (5, Value::Bytes(city)) => cities.push(city),
                (7, Value::Bytes(block)) => blocks.push(block),
                _ => {}
            }
        }
        ensure!(
            cities.len() == blocks.len(),
            "address cities and blocks do not match"
        );
        for (city, block) in cities.into_iter().zip(blocks) {
            let (mut name, mut x, mut y) = ("", 0, 0);
            for field in fields(city) {
                match field? {
                    (2, Value::Bytes(s)) => name = std::str::from_utf8(s)?,
                    (5, Value::Number(n)) => x = i64::from(u32::try_from(n)? >> 7),
                    (6, Value::Number(n)) => y = i64::from(u32::try_from(n)? >> 7),
                    _ => {}
                }
            }
            let name: Arc<str> = name.into();
            for field in fields(block) {
                if let (12, Value::Bytes(street)) = field? {
                    let start = result.len();
                    read_street(street, &name, x, y, result)?;
                    if start != result.len() {
                        let length_bytes = (usize::BITS - street.len().leading_zeros())
                            .max(1)
                            .div_ceil(7);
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
            (1, Value::Bytes(s)) => street = std::str::from_utf8(s)?,
            (3, Value::Number(n)) => x = base_x + signed(n)?,
            (4, Value::Number(n)) => y = base_y + signed(n)?,
            _ => {}
        }
    }
    for field in fields(bytes) {
        let (12, Value::Bytes(building)) = field? else {
            continue;
        };
        let (mut number, mut postcode, mut bx, mut by) = ("", "", None, None);
        for field in fields(building) {
            match field? {
                (1, Value::Bytes(s)) => number = std::str::from_utf8(s)?,
                (7, Value::Number(n)) => bx = Some(x + signed(n)?),
                (8, Value::Number(n)) => by = Some(y + signed(n)?),
                (14, Value::Bytes(s)) => postcode = std::str::from_utf8(s)?,
                _ => {}
            }
        }
        if let (Some(bx), Some(by)) = (bx, by)
            && !street.is_empty()
            && !number.is_empty()
        {
            let scale = f64::from(1 << 24);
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
