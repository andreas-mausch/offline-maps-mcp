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
pub fn inspect(section: &[u8]) -> Result<(usize, usize, usize)> {
    let mut blocks = 0;
    let mut roads = 0;
    let rules = read_rules(section)?;
    let mut graph = Graph::default();
    for field in fields(section) {
        match field? {
            (15, Value::Bytes(_)) => blocks += 1,
            (3, Value::Bytes(root)) => roads += tree(section, root, (0, 0), 0, &rules, &mut graph)?,
            _ => {}
        }
    }
    Ok((blocks, roads, graph.edges.len()))
}

type Point = (u32, u32);

#[derive(Default)]
struct Graph {
    edges: HashMap<Point, Vec<Point>>,
}

impl Graph {
    fn add(&mut self, points: &[Point], oneway: &str, roundabout: bool) {
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a == b {
                continue;
            }
            if oneway != "-1" {
                self.edges.entry(a).or_default().push(b);
            }
            if !matches!(oneway, "yes" | "1" | "true") && !(oneway.is_empty() && roundabout) {
                self.edges.entry(b).or_default().push(a);
            }
        }
    }
}

fn tree(
    section: &[u8],
    node: &[u8],
    origin: (i64, i64),
    depth: usize,
    rules: &Rules<'_>,
    graph: &mut Graph,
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
                let mut geometry = Vec::new();
                let mut is_highway = false;
                let mut oneway = "";
                let mut roundabout = false;
                for field in fields(road) {
                    match field? {
                        (1, Value::Bytes(points)) => {
                            decode_points(points, (x >> 4, y >> 4), |p| geometry.push(p))?;
                        }
                        (7, Value::Bytes(mut types)) => {
                            while !types.is_empty() {
                                let id = crate::obf::varint(&mut types)?;
                                match rules.get(&id).copied() {
                                    Some(("highway", _)) => is_highway = true,
                                    Some(("oneway", value)) => oneway = value,
                                    Some(("junction", "roundabout")) => roundabout = true,
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if is_highway && !geometry.is_empty() {
                    roads += 1;
                    graph.add(&geometry, oneway, roundabout);
                }
            }
        }
    }
    for field in fields_with_fixed_offset(node, Some(5)) {
        if let (7, Value::Bytes(child)) = field? {
            roads += tree(section, child, (x, y), depth + 1, rules, graph)?;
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
    fn respects_basic_oneway_and_roundabout_directions() {
        let (a, b) = ((0, 0), (16, 0));
        for (tag, roundabout, forward, reverse) in [
            ("yes", false, true, false),
            ("-1", false, false, true),
            ("", true, true, false),
            ("no", true, true, true),
            ("", false, true, true),
        ] {
            let mut graph = Graph::default();
            graph.add(&[a, a, b], tag, roundabout);
            assert_eq!(
                graph.edges.get(&a).map(Vec::as_slice),
                forward.then_some(&[b][..])
            );
            assert_eq!(
                graph.edges.get(&b).map(Vec::as_slice),
                reverse.then_some(&[a][..])
            );
        }
    }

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
