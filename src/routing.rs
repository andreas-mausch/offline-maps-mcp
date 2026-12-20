use crate::poi::{Field, Value, bytes, fields, next, signed};
use anyhow::{Result, ensure};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

type Rules = HashMap<u64, (Box<str>, Box<str>)>;

// Field numbers from the OsmAnd OBF routing schema.
mod field {
    pub const INDEX_RULE: u64 = 2;
    pub const INDEX_ROOT_BOX: u64 = 3;
    pub const INDEX_ENCODED_BLOCK: u64 = 15;
    pub const RULE_TAG: u64 = 3;
    pub const RULE_VALUE: u64 = 5;
    pub const RULE_ID: u64 = 7;
    pub const BOX_LEFT: u64 = 1;
    pub const BOX_RIGHT: u64 = 2;
    pub const BOX_TOP: u64 = 3;
    pub const BOX_BOTTOM: u64 = 4;
    pub const BOX_DATA_OFFSET: u64 = 5;
    pub const BOX_CHILD: u64 = 7;
    pub const BLOCK_ROAD: u64 = 6;
    pub const BLOCK_RESTRICTION: u64 = 7;
    pub const BLOCK_STRING_TABLE: u64 = 8;
    pub const STRING_TABLE_ENTRY: u64 = 1;
    pub const ROAD_STRING_NAMES: u64 = 14;
    pub const ROAD_POINTS: u64 = 1;
    pub const ROAD_TYPES: u64 = 7;
    pub const RESTRICTION_TYPE: u64 = 1;
    pub const RESTRICTION_FROM: u64 = 2;
    pub const RESTRICTION_TO: u64 = 3;
}

const COORDINATE_SHIFT: u32 = 4;

fn read_rules(input: &mut (impl Read + Seek), refs: &[(u64, u64)]) -> Result<Rules> {
    let mut rules = HashMap::new();
    for (next_id, &(pos, size)) in (1..).zip(refs) {
        input.seek(SeekFrom::Start(pos))?;
        let rule = bytes(input, size)?;
        let (mut id, mut tag, mut value) = (next_id, "", "");
        for field in fields(&rule) {
            match field? {
                (field::RULE_TAG, Value::Bytes(s)) => tag = std::str::from_utf8(s)?,
                (field::RULE_VALUE, Value::Bytes(s)) => value = std::str::from_utf8(s)?,
                (field::RULE_ID, Value::Number(n)) => id = n,
                _ => {}
            }
        }
        rules.insert(id, (tag.into(), value.into()));
    }
    Ok(rules)
}

/// Count the encoded blocks in the routing section, excluding the separate HH index.
pub fn inspect(
    input: &mut (impl Read + Seek),
    start: u64,
    size: u64,
    graph: &mut Graphs,
    area: Option<(Point, Point)>,
) -> Result<(usize, usize, usize)> {
    let mut blocks = 0;
    let mut restrictions = 0;
    let section = Section::read(input, start, size, |input, size| {
        if graph.profile.is_none() {
            blocks += 1;
            restrictions += count_restrictions(&bytes(input, size)?)?;
        }
        Ok(())
    })?;
    Ok((blocks, section.decode(input, graph, area)?, restrictions))
}

fn count_restrictions(block: &[u8]) -> Result<usize> {
    let mut count = 0;
    for field in fields(block) {
        let (field::BLOCK_RESTRICTION, Value::Bytes(record)) = field? else {
            continue;
        };
        let (mut kind, mut from, mut to) = (None, None, None);
        for field in fields(record) {
            match field? {
                (field::RESTRICTION_TYPE, Value::Number(n)) => kind = Some(n),
                (field::RESTRICTION_FROM, Value::Number(n)) => from = Some(n),
                (field::RESTRICTION_TO, Value::Number(n)) => to = Some(n),
                _ => {}
            }
        }
        ensure!(
            kind.is_some() && from.is_some() && to.is_some(),
            "incomplete turn restriction"
        );
        count += 1;
    }
    Ok(count)
}

pub type Point = (u32, u32);
type SearchTree<'a> = HashMap<Point, (u64, Option<(Point, &'a Edge)>)>;
pub const TILE_SIZE: u32 = 1 << 18;
pub fn tile_origin(p: Point) -> Point {
    (p.0 / TILE_SIZE * TILE_SIZE, p.1 / TILE_SIZE * TILE_SIZE)
}
pub type Coordinates = (f64, f64);

pub fn search_area(start: Coordinates, end: Coordinates, padding: f64) -> ((u32, u32), (u32, u32)) {
    let angular = (padding / crate::EARTH_RADIUS_M).to_degrees();
    let north = start.0.max(end.0) + angular;
    let south = start.0.min(end.0) - angular;
    let span = angular / north.abs().max(south.abs()).min(89.999).to_radians().cos();
    let west = start.1.min(end.1) - span;
    let east = start.1.max(end.1) + span;
    let x = |lon: f64| ((lon + 180.) / 360. * COORD_SCALE) as u32;
    let y = |lat: f64| {
        ((1. - lat
            .clamp(-85.05112878, 85.05112878)
            .to_radians()
            .tan()
            .asinh()
            / std::f64::consts::PI)
            / 2.
            * COORD_SCALE) as u32
    };
    let (left, right) = if west < -180. || east > 180. || (start.1 - end.1).abs() > 180. {
        (0, (1 << 31) - 1)
    } else {
        (x(west), x(east))
    };
    ((left, y(north)), (right, y(south)))
}

#[derive(
    Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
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
    profile: Option<Profile>,
    car: Graph,
    bicycle: Graph,
    foot: Graph,
}

impl Graphs {
    pub fn restrict(&mut self, area: (Point, Point)) {
        for graph in [&mut self.car, &mut self.bicycle, &mut self.foot] {
            graph.area = Some(area);
        }
    }
    pub fn into_graph(self, profile: Profile) -> Graph {
        match profile {
            Profile::Car => self.car,
            Profile::Bicycle => self.bicycle,
            _ => self.foot,
        }
    }
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            profile: Some(profile),
            ..Default::default()
        }
    }

    fn includes(&self, profile: Profile) -> bool {
        self.profile.is_none_or(|selected| selected == profile)
    }
    pub fn metadata_only() -> Self {
        let graph = || Graph {
            metadata_types: Some(Default::default()),
            ..Default::default()
        };
        Self {
            car: graph(),
            bicycle: graph(),
            foot: graph(),
            profile: None,
        }
    }
    pub fn index_vertices(&mut self) {
        for graph in [&mut self.car, &mut self.bicycle, &mut self.foot] {
            graph.index_vertices();
        }
    }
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
    area: Option<(Point, Point)>,
    metadata_types: Option<std::collections::BTreeSet<Arc<str>>>,
    edges: HashMap<Point, Vec<Edge>>,
    sources: Vec<Point>,
    destinations: Vec<(Point, Option<Arc<str>>)>,
}

#[derive(Clone)]
struct Edge {
    to: Point,
    label: RoadLabel,
}

#[derive(Clone, Default, PartialEq)]
struct RoadLabel {
    highway: Option<Arc<str>>,
    name: Option<Arc<str>>,
    reference: Option<Arc<str>>,
}

impl RoadLabel {
    fn same_name_and_ref(&self, other: &Self) -> bool {
        self.name == other.name && self.reference == other.reference
    }
}

const CAR_MAX_SPEED_KMH: f64 = 110.0;

#[cfg(test)]
#[test]
fn car_prefers_a_longer_but_faster_road() {
    let a = (1 << 30, 1 << 30);
    let b = (a.0 + 1600, a.1 + 1600);
    let c = (a.0 + 3200, a.1);
    let mut graph = Graph::default();
    let road = |kind: &str| RoadLabel {
        highway: Some(kind.into()),
        ..Default::default()
    };
    graph.add(&[a, c], "", false, &road("residential"));
    graph.add(&[a, b, c], "", false, &road("motorway"));
    let tile = Arc::new(crate::MapBlock::Road(graph));
    let route = |profile, filters: &crate::filters::TypeFilters| {
        Graph::search(a, c, profile, filters, |_| Ok(tile.clone()))
            .unwrap()
            .unwrap()
    };
    let car = route(Profile::Car, &Default::default());
    let foot = route(Profile::Foot, &Default::default());
    assert_eq!(car.points, vec![coords(a), coords(b), coords(c)]);
    assert_eq!(foot.points, vec![coords(a), coords(c)]);
    assert!(car.meters > foot.meters);
    assert!(foot.estimated_duration_s.is_none());
    let filtered = route(
        Profile::Car,
        &crate::filters::TypeFilters {
            exclude: ["motorway".into()].into(),
            ..Default::default()
        },
    );
    assert_eq!(filtered.points, foot.points);
    assert!(car.estimated_duration_s.unwrap() < filtered.estimated_duration_s.unwrap());
}

fn car_speed_kmh(highway: Option<&str>) -> f64 {
    // Class defaults based on OsmAnd's car profile, not legal speed limits.
    match highway {
        Some("motorway") => CAR_MAX_SPEED_KMH,
        Some("motorway_link" | "trunk") => 100.0,
        Some("trunk_link") => 90.0,
        Some("primary" | "primary_link") => 65.0,
        Some("secondary" | "secondary_link") => 60.0,
        Some("tertiary" | "tertiary_link") => 45.0,
        Some("service") => 30.0,
        Some("living_street") => 25.0,
        Some("track") => 15.0,
        _ => 35.0,
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Start,
    Continue,
    TurnLeft,
    TurnRight,
    UTurn,
    Arrive,
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
pub struct Maneuver {
    pub action: Action,
    pub distance_from_previous_step_m: f64,
    pub street_name: Option<String>,
    /// OBF highway tag of the segment entered at this maneuver.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way_type: Option<String>,
    /// Next named street on the route, not the name of the segment entered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toward_street_name: Option<String>,
    pub road_ref: Option<String>,
    /// Present at the start of a motorway entrance ramp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motorway_entry: Option<MotorwayTransition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motorway_interchange: Option<MotorwayTransition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motorway_exit: Option<MotorwayTransition>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub crossing_hints: Vec<CrossingHint>,
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MotorwayTransition {
    pub road_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_road_ref: Option<String>,
    /// Nearby junction POI, not an explicit link in the road graph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearby_junction: Option<NearbyJunction>,
    #[serde(skip)]
    pub ramp_ends: [Coordinates; 2],
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
pub struct NearbyJunction {
    pub name: String,
    /// OBF reference of the junction, e.g. its signed number.
    #[serde(rename = "ref")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub junction_ref: Option<String>,
    pub distance_m: f64,
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
pub struct CrossingHint {
    pub street_name: String,
    pub distance_from_maneuver_m: f64,
}

impl Maneuver {
    fn new(action: Action, distance_from_previous_step_m: f64, label: &RoadLabel) -> Self {
        Self {
            action,
            distance_from_previous_step_m,
            street_name: label.name.as_deref().map(str::to_owned),
            way_type: label.highway.as_deref().map(str::to_owned),
            toward_street_name: None,
            road_ref: label.reference.as_deref().map(str::to_owned),
            motorway_entry: None,
            motorway_interchange: None,
            motorway_exit: None,
            crossing_hints: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct RoadRoute {
    pub meters: f64,
    pub estimated_duration_s: Option<f64>,
    pub points: Vec<Coordinates>,
    pub directions: Vec<Maneuver>,
}

impl Graph {
    pub fn weight(&self) -> usize {
        let mut strings = std::collections::HashSet::new();
        self.edges.capacity() * 48
            + self
                .edges
                .values()
                .map(|edges| {
                    edges.capacity() * size_of::<Edge>()
                        + edges
                            .iter()
                            .map(|e| {
                                [&e.label.highway, &e.label.name, &e.label.reference]
                                    .into_iter()
                                    .flatten()
                                    .filter(|s| strings.insert(s.as_ptr()))
                                    .map(|s| 32 + s.len())
                                    .sum::<usize>()
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
            + self.sources.capacity() * size_of::<Point>()
            + self.destinations.capacity() * size_of::<(Point, Option<Arc<str>>)>()
    }

    pub fn snap(
        &self,
        target: Coordinates,
        incoming: bool,
        filters: &crate::filters::TypeFilters,
    ) -> Option<Point> {
        if incoming {
            nearest(
                self.destinations
                    .iter()
                    .filter(|(_, kind)| filters.allows(kind.as_deref()))
                    .map(|e| e.0),
                target,
            )
        } else {
            nearest(
                self.edges
                    .iter()
                    .filter(|(_, edges)| {
                        edges
                            .iter()
                            .any(|e| filters.allows(e.label.highway.as_deref()))
                    })
                    .map(|(&p, _)| p),
                target,
            )
        }
    }

    pub fn search(
        start: Point,
        end: Point,
        profile: Profile,
        filters: &crate::filters::TypeFilters,
        mut tile: impl FnMut(Point) -> Result<Arc<crate::MapBlock>>,
    ) -> Result<Option<RoadRoute>> {
        use std::{cmp::Reverse, collections::BinaryHeap};
        let timed = profile == Profile::Car;
        // Costs are microseconds for cars and millimetres otherwise.
        const MICROS_PER_SECOND: f64 = 1_000_000.0;
        let goal = coords(end);
        let estimate = |p| {
            let distance = meters(coords(p), goal);
            if timed {
                // The fastest possible speed is a lower bound on remaining cost.
                return (distance * 3.6 * MICROS_PER_SECOND / CAR_MAX_SPEED_KMH) as u64;
            }
            // OBF vertices are on the 16-unit grid. Even at the Mercator
            // latitude limit distinct vertices are over 25 mm apart, so
            // scaling by 0.98 covers rounding down by up to half a mm per edge.
            (distance * 980.0) as u64
        };
        let mut queue = BinaryHeap::from([Reverse((estimate(start), 0, start))]);
        let mut visited = HashMap::from([(start, (0, None::<(Point, Edge)>))]);
        let mut current_tile = None;
        while let Some(Reverse((_, cost, p))) = queue.pop() {
            if visited[&p].0 != cost {
                continue;
            }
            if p == end {
                let mut path = Vec::new();
                let mut vertices = vec![p];
                let mut p = p;
                while let Some((previous, edge)) = &visited[&p].1 {
                    path.push(&edge.label);
                    p = *previous;
                    vertices.push(p);
                }
                path.reverse();
                vertices.reverse();
                let points: Vec<_> = vertices.iter().copied().map(coords).collect();
                let mut error = None;
                let steps = directions(&points, &path, |i| match tile(vertices[i]) {
                    Ok(block) => {
                        block
                            .road()
                            .crossings(vertices[i - 1], vertices[i], vertices[i + 1])
                    }
                    Err(e) => {
                        error = Some(e);
                        Vec::new()
                    }
                });
                if let Some(e) = error {
                    return Err(e);
                }
                return Ok(Some(RoadRoute {
                    meters: points
                        .windows(2)
                        .map(|pair| (meters(pair[0], pair[1]) * 1000.0).round())
                        .sum::<f64>()
                        / 1000.0,
                    estimated_duration_s: timed.then_some(cost as f64 / MICROS_PER_SECOND),
                    points,
                    directions: steps,
                }));
            }
            ensure!(
                visited.len() <= 1_000_000 && queue.len() <= 2_000_000,
                "road search exceeded its memory budget"
            );
            let key = tile_origin(p);
            if current_tile
                .as_ref()
                .is_none_or(|(previous, _)| *previous != key)
            {
                current_tile = Some((key, tile(key)?));
            }
            for edge in current_tile
                .as_ref()
                .unwrap()
                .1
                .road()
                .edges
                .get(&p)
                .into_iter()
                .flatten()
                .filter(|e| filters.allows(e.label.highway.as_deref()))
            {
                let next = edge.to;
                let distance = meters(coords(p), coords(next));
                let edge_cost = if timed {
                    let speed = car_speed_kmh(edge.label.highway.as_deref());
                    (distance * 3.6 * MICROS_PER_SECOND / speed).ceil() as u64
                } else {
                    (distance * 1000.0).round() as u64
                };
                let candidate = cost + edge_cost;
                if visited.get(&next).is_none_or(|(old, _)| candidate < *old) {
                    visited.insert(next, (candidate, Some((p, edge.clone()))));
                    queue.push(Reverse((
                        candidate.saturating_add(estimate(next)),
                        candidate,
                        next,
                    )));
                }
            }
        }
        Ok(None)
    }
    fn index_vertices(&mut self) {
        self.sources = self.edges.keys().copied().collect();
        self.sources.sort_unstable();
        self.destinations = self
            .edges
            .values()
            .flatten()
            .map(|edge| (edge.to, edge.label.highway.clone()))
            .collect();
        self.destinations.sort_unstable();
        self.destinations.dedup();
    }

    pub fn walks(
        &self,
        from: Coordinates,
        to: &[Coordinates],
        limit: f64,
    ) -> Vec<Option<RoadRoute>> {
        let snap = |target: Coordinates| {
            nearest(
                candidates(&self.sources, target, |&p| p).iter().copied(),
                target,
            )
        };
        let Some(start) = snap(from) else {
            return vec![None; to.len()];
        };
        let targets: Vec<_> = to.iter().copied().map(snap).collect();
        let visited = self.shortest_tree(
            start,
            targets.iter().flatten().copied().collect(),
            (limit * 1000.0) as u64,
            |_| true,
        );
        targets
            .into_iter()
            .map(|target| {
                let (cost, path) = Self::extract_path(&visited, target?)?;
                Some(self.make_route(start, cost, &path))
            })
            .collect()
    }

    pub fn types(&self) -> impl Iterator<Item = &str> {
        self.edges
            .values()
            .flatten()
            .filter_map(|edge| edge.label.highway.as_deref())
            .chain(self.metadata_types.iter().flatten().map(AsRef::as_ref))
    }

    #[cfg(test)]
    pub fn route(
        &self,
        start: Coordinates,
        end: Coordinates,
        filters: &crate::filters::TypeFilters,
    ) -> Option<RoadRoute> {
        let allowed = |edge: &Edge| filters.allows(edge.label.highway.as_deref());
        let start = nearest(
            candidates(&self.sources, start, |&p| p)
                .iter()
                .copied()
                .filter(|p| self.edges[p].iter().any(allowed)),
            start,
        )?;
        let end = nearest(
            candidates(&self.destinations, end, |entry| entry.0)
                .iter()
                .filter(|(_, highway)| filters.allows(highway.as_deref()))
                .map(|&(p, _)| p),
            end,
        )?;
        self.route_between(start, end, u64::MAX, allowed)
    }

    #[cfg(test)]
    fn route_between(
        &self,
        start: Point,
        end: Point,
        limit_mm: u64,
        allowed: impl Fn(&Edge) -> bool,
    ) -> Option<RoadRoute> {
        let (cost, path) = self.shortest(start, end, limit_mm, allowed)?;
        Some(self.make_route(start, cost, &path))
    }

    fn make_route(&self, start: Point, cost: u64, path: &[&Edge]) -> RoadRoute {
        let points: Vec<_> = std::iter::once(coords(start))
            .chain(path.iter().map(|edge| coords(edge.to)))
            .collect();
        let names: Vec<_> = path.iter().map(|edge| &edge.label).collect();
        let vertices: Vec<_> = std::iter::once(start)
            .chain(path.iter().map(|e| e.to))
            .collect();
        let directions = directions(&points, &names, |i| {
            self.crossings(vertices[i - 1], vertices[i], vertices[i + 1])
        });
        RoadRoute {
            meters: cost as f64 / 1000.0,
            estimated_duration_s: None,
            points,
            directions,
        }
    }

    fn crossings(&self, previous: Point, junction: Point, next: Point) -> Vec<String> {
        let vector = |p: Point| {
            (
                f64::from(p.0) - f64::from(junction.0),
                f64::from(p.1) - f64::from(junction.1),
            )
        };
        let (a, b) = (vector(previous), vector(next));
        let cross = |a: (f64, f64), b: (f64, f64)| a.0 * b.1 - a.1 * b.0;
        // Orient both route vectors forward. Only count branches that are
        // on the same side of both vectors, even if the route bends here.
        let side = |p| {
            let v = vector(p);
            let (before, after) = (-cross(a, v), cross(b, v));
            if before * after > 0.0 {
                before.signum()
            } else {
                0.0
            }
        };
        let branches: Vec<_> = self
            .edges
            .get(&junction)
            .into_iter()
            .flatten()
            .filter(|edge| edge.to != previous && edge.to != next)
            .filter_map(|edge| Some((edge.label.name.as_deref()?, side(edge.to), vector(edge.to))))
            .collect();
        let mut names: Vec<_> = branches
            .iter()
            .filter(|&&(name, side, v)| {
                branches.iter().any(|&(other, opposite, w)| {
                    name == other && side * opposite < 0.0 && v.0 * w.0 + v.1 * w.1 < 0.0
                })
            })
            .map(|&(name, _, _)| name.to_owned())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    #[cfg(test)]
    fn shortest(
        &self,
        start: Point,
        end: Point,
        limit_mm: u64,
        allowed: impl Fn(&Edge) -> bool,
    ) -> Option<(u64, Vec<&Edge>)> {
        let visited = self.shortest_tree(start, [end].into(), limit_mm, allowed);
        Self::extract_path(&visited, end)
    }

    fn extract_path<'a>(
        visited: &SearchTree<'a>,
        mut point: Point,
    ) -> Option<(u64, Vec<&'a Edge>)> {
        let cost = visited.get(&point)?.0;
        let mut path = Vec::new();
        while let Some((previous, edge)) = visited[&point].1 {
            path.push(edge);
            point = previous;
        }
        path.reverse();
        Some((cost, path))
    }

    fn shortest_tree(
        &self,
        start: Point,
        mut targets: std::collections::HashSet<Point>,
        limit_mm: u64,
        allowed: impl Fn(&Edge) -> bool,
    ) -> SearchTree<'_> {
        use std::{cmp::Reverse, collections::BinaryHeap};
        let mut queue = BinaryHeap::from([Reverse((0, start))]);
        let mut visited = HashMap::from([(start, (0, None))]);
        while let Some(Reverse((cost, p))) = queue.pop() {
            if visited[&p].0 != cost {
                continue;
            }
            targets.remove(&p);
            if targets.is_empty() {
                break;
            }
            for edge in self
                .edges
                .get(&p)
                .into_iter()
                .flatten()
                .filter(|edge| allowed(edge))
            {
                let next = edge.to;
                let candidate = cost + (meters(coords(p), coords(next)) * 1000.0).round() as u64;
                if candidate <= limit_mm
                    && visited.get(&next).is_none_or(|&(old, _)| candidate < old)
                {
                    visited.insert(next, (candidate, Some((p, edge))));
                    queue.push(Reverse((candidate, next)));
                }
            }
        }
        visited
    }
    fn add(&mut self, points: &[Point], oneway: &str, roundabout: bool, label: &RoadLabel) {
        if let Some(types) = &mut self.metadata_types {
            if let Some(highway) = &label.highway
                && points.windows(2).any(|pair| pair[0] != pair[1])
                && !types.contains(highway)
            {
                types.insert(highway.clone());
            }
            return;
        }
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a == b
                || self.area.is_some_and(|(lo, hi)| {
                    let inside =
                        |p: Point| (lo.0..=hi.0).contains(&p.0) && (lo.1..=hi.1).contains(&p.1);
                    !inside(a) && !inside(b)
                })
            {
                continue;
            }
            if oneway != "-1" {
                self.edges.entry(a).or_default().push(Edge {
                    to: b,
                    label: label.clone(),
                });
            }
            let forward_only =
                matches!(oneway, "yes" | "1" | "true") || (oneway.is_empty() && roundabout);
            if !forward_only {
                self.edges.entry(b).or_default().push(Edge {
                    to: a,
                    label: label.clone(),
                });
            }
        }
    }
}

const SNAP_RADIUS_M: f64 = 100.0;

fn candidates<T>(vertices: &[T], target: Coordinates, point: impl Fn(&T) -> Point) -> &[T] {
    let angular = (SNAP_RADIUS_M / crate::EARTH_RADIUS_M).to_degrees();
    let latitude = (target.0.abs() + angular).min(90.0);
    let span = (angular / latitude.to_radians().cos()).min(180.0);
    let (west, east) = (target.1 - span, target.1 + span);
    if west < -180.0 || east > 180.0 {
        return vertices;
    }
    let first = vertices.partition_point(|entry| longitude(point(entry).0) < west);
    let last = vertices.partition_point(|entry| longitude(point(entry).0) <= east);
    &vertices[first..last]
}

fn nearest(points: impl Iterator<Item = Point>, target: Coordinates) -> Option<Point> {
    points
        .map(|p| (meters(coords(p), target), p))
        .filter(|(d, _)| *d <= SNAP_RADIUS_M)
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, p)| p)
}

const COORD_SCALE: f64 = (1u64 << 31) as f64;

fn longitude(x: u32) -> f64 {
    360.0 * x as f64 / COORD_SCALE - 180.0
}

pub fn coords((x, y): Point) -> (f64, f64) {
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * y as f64 / COORD_SCALE))
        .sinh()
        .atan()
        .to_degrees();
    (lat, longitude(x))
}

fn meters(a: (f64, f64), b: (f64, f64)) -> f64 {
    crate::distance(a.0, a.1, b.0, b.1)
}

#[derive(Clone, Copy)]
enum MotorwayKind {
    Entry,
    Interchange,
    Exit,
}

fn directions(
    points: &[Coordinates],
    names: &[&RoadLabel],
    mut crossings: impl FnMut(usize) -> Vec<String>,
) -> Vec<Maneuver> {
    const STRAIGHT_THRESHOLD_DEG: f64 = 30.0;
    const U_TURN_THRESHOLD_DEG: f64 = 150.0;
    const MAX_CONNECTOR_M: f64 = 30.0;
    const CONTINUATION_LOOKAHEAD_M: f64 = 80.0;
    fn bearing((lat, lon): Coordinates, (next_lat, next_lon): Coordinates) -> f64 {
        let (lat, next_lat) = (lat.to_radians(), next_lat.to_radians());
        let delta = (next_lon - lon).to_radians();
        (delta.sin() * next_lat.cos())
            .atan2(lat.cos() * next_lat.sin() - lat.sin() * next_lat.cos() * delta.cos())
            .to_degrees()
    }
    let empty = RoadLabel::default();
    let Some(first) = names.first() else {
        return vec![Maneuver::new(Action::Arrive, 0.0, &empty)];
    };
    let mut steps = vec![Maneuver::new(Action::Start, 0.0, first)];
    let mut leg = 0.0;
    let turn_angle =
        |incoming: f64, outgoing: f64| (outgoing - incoming + 180.0).rem_euclid(360.0) - 180.0;
    for (i, pair) in points.windows(2).enumerate() {
        let highway = |j: usize| names[j].highway.as_deref();
        let transition = if i > 0
            && highway(i - 1) == Some("motorway")
            && highway(i) == Some("motorway")
        {
            names[i - 1]
                .reference
                .as_ref()
                .zip(names[i].reference.as_ref())
                .filter(|(from, to)| from != to)
                .map(|(from, to)| {
                    (
                        MotorwayKind::Interchange,
                        MotorwayTransition {
                            road_ref: Some(to.to_string()),
                            from_road_ref: Some(from.to_string()),
                            nearby_junction: None,
                            ramp_ends: [points[i]; 2],
                        },
                    )
                })
        } else if highway(i) == Some("motorway_link")
            && (i == 0 || highway(i - 1) != Some("motorway_link"))
        {
            let from_motorway = i > 0 && highway(i - 1) == Some("motorway");
            (i + 1..names.len())
                .find(|&j| highway(j) != Some("motorway_link"))
                .and_then(|j| {
                    let to_motorway = highway(j) == Some("motorway");
                    let from_ref = if from_motorway { names[i - 1].reference.as_deref() } else { None };
                    let to_ref = names[j]
                        .reference
                        .as_deref()
                        .or_else(|| {
                            names[i..j]
                                .iter()
                                .find_map(|label| label.reference.as_deref())
                        });
                    let kind = match (from_motorway, to_motorway) {
                        (false, true) => MotorwayKind::Entry,
                        (true, false) => MotorwayKind::Exit,
                        (true, true) if matches!((from_ref, to_ref), (Some(a), Some(b)) if a != b) => MotorwayKind::Interchange,
                        _ => return None,
                    };
                    Some((kind, MotorwayTransition {
                        road_ref: if matches!(kind, MotorwayKind::Exit) { from_ref } else { to_ref }.map(str::to_owned),
                        from_road_ref: if matches!(kind, MotorwayKind::Interchange) { from_ref.map(str::to_owned) } else { None },
                        nearby_junction: None,
                        ramp_ends: [points[i], points[j]],
                    }))
                })
        } else {
            None
        };
        let crossing_streets = if i > 0 && names[i].name.is_none() && names[i - 1].name.is_none() {
            crossings(i)
        } else {
            Vec::new()
        };
        if i > 0 && (transition.is_some() || !names[i].same_name_and_ref(names[i - 1])) {
            let incoming = bearing(pair[0], points[i - 1]) + 180.0;
            let outgoing = bearing(pair[0], pair[1]);
            let angle = turn_angle(incoming, outgoing);
            // A short connector can have a misleading bearing when it joins
            // a separately mapped path that continues in the same direction.
            let continues = names[i - 1].name.is_some()
                && names[i].name.is_none()
                && names[i].reference.is_none()
                && meters(pair[0], pair[1]) <= MAX_CONNECTOR_M
                && i + 1 < names.len()
                && names[i + 1].same_name_and_ref(names[i])
                && !crossings(i + 1).is_empty()
                && (i + 1..names.len())
                    .take_while(|&j| names[j].same_name_and_ref(names[i]))
                    .map(|j| points[j + 1])
                    .find(|&p| meters(pair[0], p) >= CONTINUATION_LOOKAHEAD_M)
                    .is_some_and(|p| {
                        turn_angle(incoming, bearing(pair[0], p)).abs() <= STRAIGHT_THRESHOLD_DEG
                    });
            let action = if angle.abs() >= U_TURN_THRESHOLD_DEG {
                Action::UTurn
            } else if angle < -STRAIGHT_THRESHOLD_DEG {
                Action::TurnLeft
            } else if angle > STRAIGHT_THRESHOLD_DEG {
                Action::TurnRight
            } else {
                Action::Continue
            };
            if !continues || transition.is_some() {
                steps.push(Maneuver::new(action, leg, names[i]));
                leg = 0.0;
            }
        }
        if let Some((kind, transition)) = transition {
            let step = steps.last_mut().unwrap();
            *match kind {
                MotorwayKind::Entry => &mut step.motorway_entry,
                MotorwayKind::Interchange => &mut step.motorway_interchange,
                MotorwayKind::Exit => &mut step.motorway_exit,
            } = Some(transition);
        }
        steps
            .last_mut()
            .unwrap()
            .crossing_hints
            .extend(
                crossing_streets
                    .into_iter()
                    .map(|street_name| CrossingHint {
                        street_name,
                        distance_from_maneuver_m: leg,
                    }),
            );
        leg += meters(pair[0], pair[1]);
    }
    steps.push(Maneuver::new(Action::Arrive, leg, &empty));
    let mut next_name = None;
    for step in steps.iter_mut().rev() {
        if let Some(name) = &step.street_name {
            next_name = Some(name.clone());
        } else if matches!(
            step.action,
            Action::TurnLeft | Action::TurnRight | Action::UTurn
        ) {
            step.toward_street_name = next_name.clone();
        }
    }
    steps
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds {
    left: i64,
    right: i64,
    top: i64,
    bottom: i64,
}

impl Bounds {
    fn intersects(&self, (lo, hi): (Point, Point)) -> bool {
        self.left - 16 <= i64::from(hi.0)
            && self.right + 16 >= i64::from(lo.0)
            && self.top - 16 <= i64::from(hi.1)
            && self.bottom + 16 >= i64::from(lo.1)
    }
}

/// Section directory shared across tile loads. Road payloads are still read on demand.
pub struct Section {
    end: u64,
    roots: Vec<(Range<u64>, Bounds)>,
    rule_refs: Vec<(u64, u64)>,
    rules: OnceLock<Result<Rules>>,
}

impl Section {
    pub fn read<R: Read + Seek>(
        input: &mut R,
        start: u64,
        size: u64,
        mut encoded_block: impl FnMut(&mut R, u64) -> Result<()>,
    ) -> Result<Self> {
        let end = start + size;
        let mut roots = Vec::new();
        let mut rule_refs = Vec::new();
        input.seek(SeekFrom::Start(start))?;
        while let Some((field, value)) = next(input, end, None)? {
            if let Field::Block(pos, size) = value {
                match field {
                    field::INDEX_RULE => rule_refs.push((pos, size)),
                    field::INDEX_ROOT_BOX => roots.push((
                        pos..pos + size,
                        box_header(input, pos + size, Bounds::default())?.0,
                    )),
                    field::INDEX_ENCODED_BLOCK => encoded_block(input, size)?,
                    _ => {}
                }
                input.seek(SeekFrom::Start(pos + size))?;
            }
        }
        Ok(Self {
            end,
            roots,
            rule_refs,
            rules: OnceLock::new(),
        })
    }

    pub fn intersects(&self, area: (Point, Point)) -> bool {
        self.roots.iter().any(|(_, bounds)| bounds.intersects(area))
    }

    pub fn decode(
        &self,
        input: &mut (impl Read + Seek),
        graph: &mut Graphs,
        area: Option<(Point, Point)>,
    ) -> Result<usize> {
        let mut roads = 0;
        for (root, bounds) in &self.roots {
            if area.is_some_and(|area| !bounds.intersects(area)) {
                continue;
            }
            input.seek(SeekFrom::Start(root.start))?;
            tree(
                input,
                root.clone(),
                self.end,
                Bounds::default(),
                0,
                area,
                &mut |input, block| {
                    let rules = self
                        .rules
                        .get_or_init(|| read_rules(input, &self.rule_refs))
                        .as_ref()
                        .map_err(|e| anyhow::anyhow!("{e:#}"))?;
                    roads += decode_block(
                        &block.read(input, self.end)?,
                        (block.bounds.left, block.bounds.top),
                        rules,
                        graph,
                    )?;
                    Ok(())
                },
            )?;
        }
        Ok(roads)
    }
}

struct DataBlockRef {
    offset: u64,
    bounds: Bounds,
}

impl DataBlockRef {
    fn read(&self, input: &mut (impl Read + Seek), end: u64) -> Result<Vec<u8>> {
        input.seek(SeekFrom::Start(self.offset))?;
        let size = crate::obf::varint(input)?;
        let pos = input.stream_position()?;
        ensure!(pos <= end && size <= end - pos, "truncated routing block");
        bytes(input, size)
    }
}

fn tree<R: Read + Seek>(
    input: &mut R,
    node: std::ops::Range<u64>,
    end: u64,
    parent: Bounds,
    depth: usize,
    area: Option<(Point, Point)>,
    visit: &mut impl FnMut(&mut R, DataBlockRef) -> Result<()>,
) -> Result<()> {
    ensure!(depth < 64, "routing tree is too deep");
    let (bounds, shift) = box_header(input, node.end, parent)?;
    if area.is_some_and(|area| !bounds.intersects(area)) {
        return Ok(());
    }
    if let Some(shift) = shift.filter(|&s| s != 0) {
        ensure!(shift < end - node.start, "routing block outside section");
        visit(
            input,
            DataBlockRef {
                offset: node.start + shift,
                bounds,
            },
        )?;
    }
    input.seek(SeekFrom::Start(node.start))?;
    while let Some((field, value)) = next(input, node.end, Some(field::BOX_DATA_OFFSET))? {
        if let Field::Block(pos, size) = value {
            if field == field::BOX_CHILD {
                tree(input, pos..pos + size, end, bounds, depth + 1, area, visit)?;
            }
            input.seek(SeekFrom::Start(pos + size))?;
        }
    }
    Ok(())
}

fn box_header(
    input: &mut (impl Read + Seek),
    end: u64,
    parent: Bounds,
) -> Result<(Bounds, Option<u64>)> {
    let mut bounds = parent;
    let mut shift = None;
    while let Some((field, value)) = next(input, end, Some(field::BOX_DATA_OFFSET))? {
        match (field, value) {
            (field::BOX_LEFT, Field::Number(n)) => bounds.left = parent.left + signed(n)?,
            (field::BOX_RIGHT, Field::Number(n)) => bounds.right = parent.right + signed(n)?,
            (field::BOX_TOP, Field::Number(n)) => bounds.top = parent.top + signed(n)?,
            (field::BOX_BOTTOM, Field::Number(n)) => bounds.bottom = parent.bottom + signed(n)?,
            (field::BOX_DATA_OFFSET, Field::Number(n)) => shift = Some(n),
            (_, Field::Block(pos, size)) => {
                input.seek(SeekFrom::Start(pos + size))?;
            }
            _ => {}
        }
    }
    Ok((bounds, shift))
}

fn decode_block(
    block: &[u8],
    (x, y): (i64, i64),
    rules: &Rules,
    graph: &mut Graphs,
) -> Result<usize> {
    let mut roads = 0;
    let mut strings = Vec::<Arc<str>>::new();
    for field in fields(block) {
        if let (field::BLOCK_STRING_TABLE, Value::Bytes(table)) = field? {
            for entry in fields(table) {
                if let (field::STRING_TABLE_ENTRY, Value::Bytes(text)) = entry? {
                    strings.push(Arc::from(std::str::from_utf8(text)?));
                }
            }
        }
    }
    for field in fields(block) {
        if let (field::BLOCK_ROAD, Value::Bytes(road)) = field? {
            let mut geometry = Vec::new();
            let mut highway = "";
            let mut access = [None; 4];
            let (mut bicycle, mut foot, mut bike_oneway) = (None, None, None);
            let mut oneway = "";
            let mut roundabout = false;
            let (mut name, mut reference) = (None, None);
            for field in fields(road) {
                match field? {
                    (field::ROAD_STRING_NAMES, Value::Bytes(mut names)) => {
                        while !names.is_empty() {
                            let id = crate::obf::varint(&mut names)?;
                            let index = usize::try_from(crate::obf::varint(&mut names)?)?;
                            let text = strings.get(index).filter(|s| !s.is_empty());
                            match rules.get(&id).map(|rule| rule.0.as_ref()) {
                                Some("name") => name = text,
                                Some("ref") => reference = text,
                                _ => {}
                            }
                        }
                    }
                    (field::ROAD_POINTS, Value::Bytes(points)) => {
                        decode_points(
                            points,
                            (x >> COORDINATE_SHIFT, y >> COORDINATE_SHIFT),
                            |p| geometry.push(p),
                        )?;
                    }
                    (field::ROAD_TYPES, Value::Bytes(mut types)) => {
                        while !types.is_empty() {
                            let id = crate::obf::varint(&mut types)?;
                            match rules
                                .get(&id)
                                .map(|(tag, value)| (tag.as_ref(), value.as_ref()))
                            {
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
                let label = RoadLabel {
                    highway: Some(Arc::from(highway)),
                    name: name.cloned(),
                    reference: reference.cloned(),
                };
                roads += 1;
                if graph.includes(Profile::Car) && allows_car(highway, access) {
                    graph.car.add(
                        &geometry,
                        oneway,
                        roundabout || matches!(highway, "motorway" | "motorway_link"),
                        &label,
                    );
                }
                if graph.includes(Profile::Bicycle)
                    && allows_active(highway, &[access[0], access[1], bicycle], true)
                {
                    graph
                        .bicycle
                        .add(&geometry, bike_oneway.unwrap_or(oneway), roundabout, &label);
                }
                if graph.includes(Profile::Foot)
                    && allows_active(highway, &[access[0], foot], false)
                {
                    graph.foot.add(&geometry, "no", false, &label);
                }
            }
        }
    }
    Ok(roads)
}

fn decode_points(
    mut data: &[u8],
    (mut x, mut y): (i64, i64),
    mut emit: impl FnMut((u32, u32)),
) -> Result<()> {
    const LIMIT: i64 = 1 << (31 - COORDINATE_SHIFT);
    while !data.is_empty() {
        x += signed(crate::obf::varint(&mut data)?)?;
        y += signed(crate::obf::varint(&mut data)?)?;
        ensure!(
            (0..LIMIT).contains(&x) && (0..LIMIT).contains(&y),
            "routing point outside map"
        );
        emit((
            (x as u32) << COORDINATE_SHIFT,
            (y as u32) << COORDINATE_SHIFT,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_walk_targets_within_the_distance_limit() {
        let a = (1 << 30, 1 << 30);
        let b = (a.0 + 4096, a.1);
        let c = (b.0 + 4096, a.1);
        let mut graph = Graph::default();
        graph.add(&[a, b, c], "no", false, &RoadLabel::default());
        graph.index_vertices();
        let routes = graph.walks(coords(a), &[coords(b), coords(c), coords(b)], 100.0);
        assert_eq!(routes[0].as_ref().unwrap().points, [coords(a), coords(b)]);
        assert!(routes[1].is_none());
        assert_eq!(routes[2].as_ref().unwrap().points, [coords(a), coords(b)]);
    }

    #[test]
    fn enumerates_block_references_without_decoding_payloads() {
        let mut input = std::io::Cursor::new([8, 2, 16, 4, 24, 1, 32, 3, 46, 0, 0, 0, 13, 255]);
        let mut offsets = Vec::new();
        let parent = Bounds {
            left: 16,
            right: 24,
            top: 32,
            bottom: 40,
        };
        tree(&mut input, 0..13, 14, parent, 0, None, &mut |_, block| {
            offsets.push((block.offset, block.bounds));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            offsets,
            [(
                13,
                Bounds {
                    left: 17,
                    right: 26,
                    top: 31,
                    bottom: 38
                }
            )]
        );
    }

    #[test]
    fn reuses_section_rules_but_reads_road_payloads_on_demand() {
        let mut data = vec![
            18, 22, 26, 7, b'h', b'i', b'g', b'h', b'w', b'a', b'y', 42, 11, b'r', b'e', b's',
            b'i', b'd', b'e', b'n', b't', b'i', b'a', b'l',
            // Root box points to the length prefix following the block tag.
            30, 0, 0, 0, 5, 46, 0, 0, 0, 6, 122, 11, 50, 9, 10, 4, 0, 0, 2, 0, 58, 1, 1,
        ];
        let size = data.len() as u64;
        let mut input = std::io::Cursor::new(&mut data);
        let section = Section::read(&mut input, 0, size, |_, _| Ok(())).unwrap();
        let mut graphs = Graphs::for_profile(Profile::Car);
        assert!(section.intersects(((0, 0), (16, 16))));
        assert_eq!(section.decode(&mut input, &mut graphs, None).unwrap(), 1);
        assert!(graphs.car.edges.contains_key(&(0, 0)));

        // The next load reads fresh road bytes, but no longer reads the rules.
        input.get_mut()[2] = 0;
        let mut graphs = Graphs::for_profile(Profile::Car);
        assert_eq!(section.decode(&mut input, &mut graphs, None).unwrap(), 1);
        assert!(graphs.car.edges.contains_key(&(0, 0)));
        *input.get_mut().last_mut().unwrap() = 2;
        let mut graphs = Graphs::for_profile(Profile::Car);
        assert_eq!(section.decode(&mut input, &mut graphs, None).unwrap(), 0);
    }

    #[test]
    fn decodes_a_data_block_without_its_routing_tree() {
        let mut graphs = Graphs::for_profile(Profile::Car);
        let rules = HashMap::from([(1, ("highway".into(), "residential".into()))]);
        // One road with two delta-encoded points and one type ID.
        let block = [50, 9, 10, 4, 0, 0, 2, 0, 58, 1, 1];
        assert_eq!(
            decode_block(&block, (0, 0), &rules, &mut graphs).unwrap(),
            1
        );
        assert!(graphs.car.edges.contains_key(&(0, 0)));
        assert!(graphs.foot.edges.is_empty());
    }

    #[test]
    fn directions_accumulate_distance_and_describe_name_changes() {
        let points = [
            (0., 0.),
            (0.016, 0.),
            (0.0324, 0.),
            (0.0324, 0.001),
            (0.0334, 0.001),
        ];
        let first = RoadLabel {
            highway: None,
            name: Some(Arc::from("First Street")),
            reference: None,
        };
        let second = RoadLabel {
            highway: None,
            name: None,
            reference: Some(Arc::from("HF039")),
        };
        let steps = directions(
            &points,
            &[&first, &first, &second, &RoadLabel::default()],
            |_| Vec::new(),
        );
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[1].action, Action::TurnRight);
        assert!((steps[1].distance_from_previous_step_m - 3600.0).abs() < 5.0);
        assert_eq!(steps[1].road_ref.as_deref(), Some("HF039"));
        assert_eq!(steps[1].street_name, None);
        assert_eq!(steps[2].action, Action::TurnLeft);
        assert_eq!(steps[3].action, Action::Arrive);
    }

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
    fn road_filter_excludes_edges_from_search_and_snapping() {
        let mut graph = Graph::default();
        let (a, b, c) = (
            (1 << 30, 1 << 30),
            ((1 << 30) + 512, 1 << 30),
            ((1 << 30) + 1024, 1 << 30),
        );
        let road = |kind| RoadLabel {
            highway: Some(Arc::from(kind)),
            ..Default::default()
        };
        graph.add(&[a, b], "", false, &road("motorway"));
        graph.add(&[b, c], "", false, &road("residential"));
        graph.index_vertices();
        let filters = crate::filters::TypeFilters {
            exclude: vec!["motorway".into()],
            ..Default::default()
        };
        let route = graph.route(coords(a), coords(c), &filters).unwrap();
        assert_eq!(route.points, [coords(b), coords(c)]);
        assert!(
            graph
                .shortest(a, c, u64::MAX, |edge| filters
                    .allows(edge.label.highway.as_deref()))
                .is_none()
        );
    }

    #[test]
    fn snaps_to_a_oneway_destination_without_outgoing_edges() {
        let a = (1 << 30, 1 << 30);
        let b = ((1 << 30) + 512, 1 << 30);
        let mut graph = Graph::default();
        graph.add(&[a, b], "yes", false, &RoadLabel::default());
        graph.index_vertices();
        let route = graph
            .route(coords(a), coords(b), &Default::default())
            .unwrap();
        assert_eq!(route.points, [coords(a), coords(b)]);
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
            graph.add(&[a, a, b], tag, roundabout, &RoadLabel::default());
            assert_eq!(
                graph
                    .edges
                    .get(&a)
                    .map(|edges| edges.iter().map(|edge| edge.to).collect::<Vec<_>>()),
                forward.then_some(vec![b])
            );
            assert_eq!(
                graph
                    .edges
                    .get(&b)
                    .map(|edges| edges.iter().map(|edge| edge.to).collect::<Vec<_>>()),
                reverse.then_some(vec![a])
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
