use crate::poi::{Value, fields, signed};
use anyhow::{Result, ensure};
use std::sync::Arc;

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

pub fn read(bytes: &[u8], result: &mut Vec<Address>) -> Result<()> {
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
                    read_street(street, &name, x, y, result)?;
                }
            }
        }
    }
    Ok(())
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
