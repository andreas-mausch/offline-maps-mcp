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
pub fn inspect(section: &[u8], graph: &mut Graphs) -> Result<(usize, usize, usize)> {
    let mut blocks = 0;
    let mut roads = 0;
    let mut restrictions = 0;
    let rules = read_rules(section)?;
    for field in fields(section) {
        match field? {
            (15, Value::Bytes(block)) => {
                blocks += 1;
                restrictions += count_restrictions(block)?;
            }
            (3, Value::Bytes(root)) => roads += tree(section, root, (0, 0), 0, &rules, graph)?,
            _ => {}
        }
    }
    Ok((blocks, roads, restrictions))
}

fn count_restrictions(block: &[u8]) -> Result<usize> {
    let mut count = 0;
    for field in fields(block) {
        let (7, Value::Bytes(record)) = field? else {
            continue;
        };
        let mut present = 0;
        for field in fields(record) {
            if let (tag @ 1..=3, Value::Number(_)) = field? {
                present |= 1 << tag;
            }
        }
        ensure!(present == 0b1110, "incomplete turn restriction");
        count += 1;
    }
    Ok(count)
}

type Point = (u32, u32);
type Coordinates = (f64, f64);

#[derive(Default, Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    #[default]
    Car,
    Bicycle,
    Foot,
    Transit,
}

#[derive(Default)]
pub struct Graphs {
    car: Graph,
    bicycle: Graph,
    foot: Graph,
}

impl Graphs {
    pub fn get(&self, profile: Profile) -> Option<&Graph> {
        Some(match profile {
            Profile::Car => &self.car,
            Profile::Bicycle => &self.bicycle,
            Profile::Foot => &self.foot,
            Profile::Transit => return None,
        })
    }
}

fn allows_active(highway: &str, tags: &[Option<&str>], bicycle: bool) -> bool {
    let default = matches!(
        highway,
        "residential"
            | "living_street"
            | "service"
            | "unclassified"
            | "tertiary"
            | "secondary"
            | "primary"
            | "track"
            | "path"
            | "cycleway"
            | "pedestrian"
    ) || !bicycle && matches!(highway, "footway" | "steps");
    tags.iter().rev().flatten().next().map_or(default, |v| {
        matches!(*v, "yes" | "designated" | "permissive")
    })
}

fn allows_car(highway: &str, access: [Option<&str>; 4]) -> bool {
    let default = matches!(
        highway.trim_end_matches("_link"),
        "motorway"
            | "trunk"
            | "primary"
            | "secondary"
            | "tertiary"
            | "unclassified"
            | "residential"
            | "living_street"
            | "service"
    );
    !highway.is_empty()
        && access
            .into_iter()
            .rev()
            .flatten()
            .next()
            .map_or(default, |value| {
                matches!(value, "yes" | "permissive" | "designated")
            })
}

#[derive(Default)]
pub struct Graph {
    edges: HashMap<Point, Vec<Point>>,
}

impl Graph {
    pub fn route(&self, start: Coordinates, end: Coordinates) -> Option<(f64, Vec<Coordinates>)> {
        fn nearest(points: impl Iterator<Item = Point>, target: (f64, f64)) -> Option<Point> {
            points
                .map(|p| (meters(coords(p), target), p))
                .filter(|(d, _)| *d <= 100.0)
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
                .map(|(_, p)| p)
        }
        let start = nearest(self.edges.keys().copied(), start)?;
        let end = nearest(self.edges.values().flatten().copied(), end)?;
        let (cost, path) = self.shortest(start, end)?;
        Some((cost as f64 / 1000.0, path.into_iter().map(coords).collect()))
    }

    fn shortest(&self, start: Point, end: Point) -> Option<(u64, Vec<Point>)> {
        use std::{cmp::Reverse, collections::BinaryHeap};
        let mut queue = BinaryHeap::from([Reverse((0, start))]);
        let mut visited = HashMap::from([(start, (0, start))]);
        while let Some(Reverse((cost, p))) = queue.pop() {
            if visited[&p].0 != cost {
                continue;
            }
            if p == end {
                let mut path = vec![p];
                while *path.last()? != start {
                    path.push(visited[path.last()?].1);
                }
                path.reverse();
                return Some((cost, path));
            }
            for &next in self.edges.get(&p).into_iter().flatten() {
                let candidate = cost + (meters(coords(p), coords(next)) * 1000.0).round() as u64;
                if visited.get(&next).is_none_or(|&(old, _)| candidate < old) {
                    visited.insert(next, (candidate, p));
                    queue.push(Reverse((candidate, next)));
                }
            }
        }
        None
    }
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

fn coords((x, y): Point) -> (f64, f64) {
    const SCALE: f64 = (1u64 << 31) as f64;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * y as f64 / SCALE))
        .sinh()
        .atan()
        .to_degrees();
    (lat, 360.0 * x as f64 / SCALE - 180.0)
}

fn meters(a: (f64, f64), b: (f64, f64)) -> f64 {
    crate::distance(a.0, a.1, b.0, b.1)
}

fn tree(
    section: &[u8],
    node: &[u8],
    origin: (i64, i64),
    depth: usize,
    rules: &Rules<'_>,
    graph: &mut Graphs,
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
                let mut highway = "";
                let mut access = [None; 4];
                let (mut bicycle, mut foot, mut bike_oneway) = (None, None, None);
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
                                    Some(("highway", value)) => highway = value,
                                    Some(("access", value)) => access[0] = Some(value),
                                    Some(("vehicle", value)) => access[1] = Some(value),
                                    Some(("motor_vehicle", value)) => access[2] = Some(value),
                                    Some(("motorcar", value)) => access[3] = Some(value),
                                    Some(("bicycle", value)) => bicycle = Some(value),
                                    Some(("foot", value)) => foot = Some(value),
                                    Some(("oneway:bicycle", value)) => bike_oneway = Some(value),
                                    Some(("oneway", value)) => oneway = value,
                                    Some(("junction", "roundabout")) => roundabout = true,
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !highway.is_empty() && !geometry.is_empty() {
                    roads += 1;
                    if allows_car(highway, access) {
                        graph.car.add(
                            &geometry,
                            oneway,
                            roundabout || matches!(highway, "motorway" | "motorway_link"),
                        );
                    }
                    if allows_active(highway, &[access[0], access[1], bicycle], true) {
                        graph
                            .bicycle
                            .add(&geometry, bike_oneway.unwrap_or(oneway), roundabout);
                    }
                    if allows_active(highway, &[access[0], foot], false) {
                        graph.foot.add(&geometry, "no", false);
                    }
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
    fn counts_complete_turn_restrictions_and_rejects_missing_fields() {
        assert_eq!(count_restrictions(&[58, 6, 8, 1, 16, 0, 24, 2]).unwrap(), 1);
        assert!(count_restrictions(&[58, 4, 8, 1, 16, 0]).is_err());
    }

    #[test]
    fn distinguishes_footways_and_specific_access_overrides() {
        assert!(allows_active("steps", &[None], false));
        assert!(!allows_active("steps", &[None], true));
        assert!(allows_active("cycleway", &[Some("no"), Some("yes")], true));
        assert!(!allows_active(
            "residential",
            &[Some("yes"), Some("private")],
            false
        ));
    }

    #[test]
    fn uses_the_most_specific_static_access_tag() {
        assert!(allows_car("residential", [None; 4]));
        assert!(!allows_car("footway", [None; 4]));
        assert!(!allows_car("service", [Some("private"), None, None, None]));
        assert!(!allows_car(
            "residential",
            [Some("yes"), None, Some("no"), None]
        ));
        assert!(allows_car("service", [Some("no"), None, None, Some("yes")]));
    }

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
