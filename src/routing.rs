use crate::poi::{Value, fields, fields_with_fixed_offset, signed};
use anyhow::{Result, ensure};

/// Count the encoded blocks in the routing section, excluding the separate HH index.
pub fn inspect(section: &[u8]) -> Result<(usize, usize)> {
    let mut blocks = 0;
    let mut roads = 0;
    for field in fields(section) {
        match field? {
            (15, Value::Bytes(_)) => blocks += 1,
            (3, Value::Bytes(root)) => roads += tree(section, root, (0, 0), 0)?,
            _ => {}
        }
    }
    Ok((blocks, roads))
}

fn tree(section: &[u8], node: &[u8], origin: (i64, i64), depth: usize) -> Result<usize> {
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
                for field in fields(road) {
                    if let (1, Value::Bytes(points)) = field? {
                        decode_points(points, (x >> 4, y >> 4), |_| {})?;
                        roads += 1;
                    }
                }
            }
        }
    }
    for field in fields_with_fixed_offset(node, Some(5)) {
        if let (7, Value::Bytes(child)) = field? {
            roads += tree(section, child, (x, y), depth + 1)?;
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
