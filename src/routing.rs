use crate::poi::{Value, fields, fields_with_fixed_offset, signed};
use anyhow::{Result, ensure};
use std::collections::HashMap;

type Rules<'a> = HashMap<u64, (&'a str, &'a str)>;

fn read_rules(section: &[u8]) -> Result<Rules<'_>> {
    let mut rules = HashMap::new();
    let mut next_id = 1;
    for field in fields(section) {
        let (2, Value::Bytes(rule)) = field? else {
            continue;
        };
        let (mut id, mut tag, mut value) = (next_id, "", "");
        next_id += 1;
        for field in fields(rule) {
            match field? {
                (3, Value::Bytes(s)) => tag = std::str::from_utf8(s)?,
                (5, Value::Bytes(s)) => value = std::str::from_utf8(s)?,
                (7, Value::Number(n)) => id = n,
                _ => {}
            }
        }
        rules.insert(id, (tag, value));
    }
    Ok(rules)
}

/// Count the encoded blocks in the routing section, excluding the separate HH index.
pub fn inspect(section: &[u8]) -> Result<(usize, usize)> {
    let mut blocks = 0;
    let mut roads = 0;
    let rules = read_rules(section)?;
    for field in fields(section) {
        match field? {
            (15, Value::Bytes(_)) => blocks += 1,
            (3, Value::Bytes(root)) => roads += tree(section, root, (0, 0), 0, &rules)?,
            _ => {}
        }
    }
    Ok((blocks, roads))
}

fn tree(
    section: &[u8],
    node: &[u8],
    origin: (i64, i64),
    depth: usize,
    rules: &Rules<'_>,
) -> Result<usize> {
    ensure!(depth < 64, "routing tree is too deep");
    let (mut x, mut y) = origin;
    let mut shift = None;
    for field in fields_with_fixed_offset(node, Some(5)) {
        match field? {
            (1, Value::Number(n)) => x = origin.0 + signed(n)?,
            (3, Value::Number(n)) => y = origin.1 + signed(n)?,
            (5, Value::Bytes(raw)) => shift = Some(u32::from_be_bytes(raw.try_into()?) as usize),
            _ => {}
        }
    }
    let mut roads = 0;
    if let Some(shift) = shift.filter(|&s| s != 0) {
        let start = node.as_ptr() as usize - section.as_ptr() as usize;
        let mut data = section
            .get(
                start
                    .checked_add(shift)
                    .ok_or_else(|| anyhow::anyhow!("routing offset overflow"))?..,
            )
            .ok_or_else(|| anyhow::anyhow!("routing block outside section"))?;
        let size = usize::try_from(crate::obf::varint(&mut data)?)?;
        let block = data
            .get(..size)
            .ok_or_else(|| anyhow::anyhow!("truncated routing block"))?;
        for field in fields(block) {
            if let (6, Value::Bytes(road)) = field? {
                let mut has_geometry = false;
                let mut is_highway = false;
                for field in fields(road) {
                    match field? {
                        (1, Value::Bytes(points)) => {
                            decode_points(points, (x >> 4, y >> 4), |_| {})?;
                            has_geometry |= !points.is_empty();
                        }
                        (7, Value::Bytes(mut types)) => {
                            while !types.is_empty() {
                                let id = crate::obf::varint(&mut types)?;
                                is_highway |=
                                    rules.get(&id).is_some_and(|&(tag, _)| tag == "highway");
                            }
                        }
                        _ => {}
                    }
                }
                roads += usize::from(has_geometry && is_highway);
            }
        }
    }
    for field in fields_with_fixed_offset(node, Some(5)) {
        if let (7, Value::Bytes(child)) = field? {
            roads += tree(section, child, (x, y), depth + 1, rules)?;
        }
    }
    Ok(roads)
}

fn decode_points(
    mut data: &[u8],
    (mut x, mut y): (i64, i64),
    mut emit: impl FnMut((u32, u32)),
) -> Result<()> {
    while !data.is_empty() {
        x += signed(crate::obf::varint(&mut data)?)?;
        y += signed(crate::obf::varint(&mut data)?)?;
        ensure!(
            (0..1 << 27).contains(&x) && (0..1 << 27).contains(&y),
            "routing point outside map"
        );
        emit(((x as u32) << 4, (y as u32) << 4));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_signed_deltas_from_the_tile_origin() {
        let mut points = Vec::new();
        decode_points(&[2, 1, 5, 4], (10, 20), |p| points.push(p)).unwrap();
        assert_eq!(points, [(176, 304), (128, 336)]);
    }

    #[test]
    fn rejects_an_incomplete_or_out_of_range_point() {
        assert!(decode_points(&[0], (0, 0), |_| {}).is_err());
        assert!(decode_points(&[1, 0], (0, 0), |_| {}).is_err());
    }
}
