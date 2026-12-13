use crate::filters::TypeFilters;
use crate::poi::{Value, fields};
use crate::routing::{Coordinates, RoadRoute};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};

const MAX_ENDPOINT_METERS: f64 = 800.0;
const MAX_TRANSFER_METERS: f64 = 150.0;

#[derive(Default)]
pub struct Coverage {
    pub routes: usize,
    pub with_stops: usize,
    pub with_schedule: usize,
}

pub struct Line {
    reference: String,
    mode: Option<String>,
    stops: Vec<Stop>,
}

impl Line {
    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    fn direction(&self) -> Option<&str> {
        self.stops
            .last()
            .map(|stop| stop.name.as_str())
            .filter(|name| !name.is_empty())
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct StopHit {
    name: String,
    lat: f64,
    lon: f64,
    lines: BTreeSet<StopLine>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, serde::Serialize, schemars::JsonSchema)]
struct StopLine {
    line: String,
    /// Exact OBF route type, if available.
    mode: Option<String>,
    /// Name of the last mapped stop in this route variant, if available.
    direction: Option<String>,
    /// This is the last mapped stop for this variant, not an onward ride.
    terminates_here: bool,
}

pub fn nearby_stops(
    lines: &[Line],
    center: Coordinates,
    radius_m: f64,
    filters: &TypeFilters,
) -> Vec<crate::Nearby<StopHit>> {
    let mut hits = BTreeMap::new();
    for line in lines.iter().filter(|line| filters.allows(line.mode())) {
        for (index, stop) in line.stops.iter().enumerate() {
            let distance_m = gap(center, stop.point());
            if distance_m > radius_m {
                continue;
            }
            // Do not infer which separately mapped platforms form a station.
            let key = (stop.name.as_str(), stop.lat.to_bits(), stop.lon.to_bits());
            let hit = hits.entry(key).or_insert_with(|| crate::Nearby {
                place: StopHit {
                    name: stop.name.clone(),
                    lat: stop.lat,
                    lon: stop.lon,
                    lines: BTreeSet::new(),
                },
                distance_m,
            });
            hit.place.lines.insert(StopLine {
                line: line.reference.clone(),
                mode: line.mode.clone(),
                direction: line.direction().map(str::to_owned),
                terminates_here: index + 1 == line.stops.len(),
            });
        }
    }
    let mut hits: Vec<_> = hits.into_values().collect();
    hits.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
    hits
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Leg {
    Ride {
        line: String,
        direction: String,
        board: String,
        alight: String,
        from: Coordinates,
        to: Coordinates,
        stop_count: usize,
    },
    Walk {
        from: Coordinates,
        to: Coordinates,
        distance_m: f64,
        start_snap_m: f64,
        end_snap_m: f64,
        maneuvers: Vec<crate::routing::Maneuver>,
        #[serde(skip_serializing_if = "Option::is_none")]
        geometry: Option<Vec<Coordinates>>,
    },
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Itinerary {
    pub legs: Vec<Leg>,
    pub walking_distance_m: f64,
    pub transfers: usize,
}

type WalkId = usize;

#[derive(Clone, Default)]
struct Path {
    walks: Vec<WalkId>,
    rides: Vec<(usize, usize, usize)>,
    walking_m: f64,
    stops: usize,
}

impl Path {
    fn score(&self) -> f64 {
        // Avoid large transit detours just to save a few metres of walking.
        // This is a ranking penalty, not a travel time or a ride distance.
        const RIDE_STOP_PENALTY: f64 = 80.0;
        self.walking_m + self.stops as f64 * RIDE_STOP_PENALTY
    }

    fn better_than(&self, other: &Self) -> bool {
        (self.score(), self.walking_m) < (other.score(), other.walking_m)
    }
}

fn gap(a: Coordinates, b: Coordinates) -> f64 {
    crate::distance(a.0, a.1, b.0, b.1)
}

pub fn itineraries(
    lines: &[Line],
    start: Coordinates,
    end: Coordinates,
    geometry: bool,
    filters: &TypeFilters,
    mut walk: impl FnMut(Coordinates, &[Coordinates], f64) -> Vec<Option<RoadRoute>>,
) -> Vec<Itinerary> {
    use std::collections::{BTreeMap, HashMap};
    const MAX_RIDES: usize = 4;
    const MAX_ENDPOINT_WALK_M: f64 = 1600.0;
    const MAX_TRANSFER_WALK_M: f64 = 400.0;
    let mut cache = HashMap::new();
    let mut walks = Vec::new();
    let mut walking = |from: Coordinates, targets: &[Coordinates], limit: f64| {
        let key = |to: Coordinates| {
            (
                from.0.to_bits(),
                from.1.to_bits(),
                to.0.to_bits(),
                to.1.to_bits(),
                limit.to_bits(),
            )
        };
        let missing: Vec<_> = targets
            .iter()
            .copied()
            .filter(|&to| from != to && !cache.contains_key(&key(to)))
            .collect();
        let mut routes = if missing.is_empty() {
            Vec::new()
        } else {
            walk(from, &missing, limit)
        }
        .into_iter();
        let mut missing = missing.into_iter().peekable();
        targets
            .iter()
            .copied()
            .map(|to| {
                let fetched = if missing.next_if_eq(&to).is_some() {
                    routes.next().flatten()
                } else {
                    None
                };
                *cache.entry(key(to)).or_insert_with(|| {
                    let route = if from == to {
                        RoadRoute {
                            meters: 0.0,
                            estimated_duration_s: None,
                            points: vec![from],
                            directions: Vec::new(),
                        }
                    } else {
                        fetched?
                    };
                    let a = gap(from, *route.points.first()?);
                    let b = gap(*route.points.last()?, to);
                    let cost = route.meters + a + b;
                    let id = walks.len();
                    walks.push((from, to, route, a, b));
                    Some((id, cost))
                })
            })
            .collect::<Vec<_>>()
    };
    let mut by_name = HashMap::<_, Vec<_>>::new();
    let mut frontier = BTreeMap::new();
    for (l, line) in lines.iter().enumerate() {
        if !filters.allows(line.mode()) {
            continue;
        }
        for (i, stop) in line
            .stops
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.name.is_empty())
        {
            by_name.entry(stop.name.as_str()).or_default().push((l, i));
            if i + 1 < line.stops.len()
                && gap(start, stop.point()) <= MAX_ENDPOINT_METERS
                && let Some((id, cost)) = walking(start, &[stop.point()], MAX_ENDPOINT_WALK_M)[0]
            {
                frontier.insert(
                    (l, i),
                    Path {
                        walks: vec![id],
                        walking_m: cost,
                        ..Path::default()
                    },
                );
            }
        }
    }
    // For each remaining ride budget, record the last possible alighting
    // index. Assume every eligible transfer and egress walk succeeds: this
    // overapproximates reachability without loading a foot graph.
    let mut reachable = vec![
        lines
            .iter()
            .map(|line| {
                line.stops
                    .iter()
                    .rposition(|s| !s.name.is_empty() && gap(end, s.point()) <= MAX_ENDPOINT_METERS)
            })
            .collect::<Vec<_>>(),
    ];
    for _ in 1..MAX_RIDES {
        let previous = reachable.last().unwrap();
        let mut current = previous.clone();
        for (l, line) in lines
            .iter()
            .enumerate()
            .filter(|(_, l)| filters.allows(l.mode()))
        {
            let start = previous[l].map_or(1, |exit| exit + 1);
            for (exit, stop) in line
                .stops
                .iter()
                .enumerate()
                .skip(start)
                .rev()
                .filter(|(_, s)| !s.name.is_empty())
            {
                if by_name[stop.name.as_str()].iter().any(|&(other, board)| {
                    previous[other].is_some_and(|exit| board < exit)
                        && lines[other].reference != line.reference
                        && gap(stop.point(), lines[other].stops[board].point())
                            <= MAX_TRANSFER_METERS
                }) {
                    current[l] = Some(exit);
                    break;
                }
            }
        }
        reachable.push(current);
    }
    let mut winners: Vec<Path> = Vec::new();
    for count in 1..=MAX_RIDES {
        let mut next = BTreeMap::<_, Path>::new();
        let mut best: Option<Path> = None;
        for ((l, board), path) in frontier {
            if reachable[MAX_RIDES - count][l].is_none_or(|exit| board >= exit) {
                continue;
            }
            if winners
                .last()
                .is_some_and(|p| path.walking_m >= p.walking_m)
            {
                continue;
            }
            let line = &lines[l];
            for (exit, stop) in line
                .stops
                .iter()
                .enumerate()
                .skip(board + 1)
                .filter(|(_, s)| !s.name.is_empty())
            {
                let extend = |id, cost: f64| {
                    let mut candidate = path.clone();
                    candidate.walks.push(id);
                    candidate.rides.push((l, board, exit));
                    candidate.stops += exit - board;
                    candidate.walking_m += cost;
                    candidate
                };
                if gap(end, stop.point()) <= MAX_ENDPOINT_METERS
                    && let Some((id, cost)) = walking(stop.point(), &[end], MAX_ENDPOINT_WALK_M)[0]
                {
                    let candidate = extend(id, cost);
                    if best
                        .as_ref()
                        .is_none_or(|other| candidate.better_than(other))
                    {
                        best = Some(candidate);
                    }
                }
                if count == MAX_RIDES {
                    continue;
                }
                let mut transfers = Vec::new();
                for &(other, index) in &by_name[stop.name.as_str()] {
                    let target = &lines[other].stops[index];
                    if lines[other].reference == line.reference
                        || reachable[MAX_RIDES - count - 1][other].is_none_or(|exit| index >= exit)
                        || index + 1 == lines[other].stops.len()
                        || gap(stop.point(), target.point()) > MAX_TRANSFER_METERS
                    {
                        continue;
                    }
                    // Walking can only increase the current cost.
                    let lower = path.walking_m;
                    if winners.last().is_some_and(|p| p.walking_m < lower) {
                        continue;
                    }
                    transfers.push(((other, index), target.point()));
                }
                let targets: Vec<_> = transfers.iter().map(|(_, point)| *point).collect();
                for (((other, index), _), result) in
                    transfers
                        .into_iter()
                        .zip(walking(stop.point(), &targets, MAX_TRANSFER_WALK_M))
                {
                    if let Some((id, cost)) = result {
                        let candidate = extend(id, cost);
                        let slot = next
                            .entry((other, index))
                            .or_insert_with(|| candidate.clone());
                        if candidate.better_than(slot) {
                            *slot = candidate;
                        }
                    }
                }
            }
        }
        if let Some(path) = best
            && winners.last().is_none_or(|p| path.walking_m < p.walking_m)
        {
            winners.push(path);
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    winners
        .into_iter()
        .map(|path| {
            let mut legs = Vec::new();
            for (i, id) in path.walks.into_iter().enumerate() {
                let (from, to, route, start_snap_m, end_snap_m) = &walks[id];
                if from != to {
                    legs.push(Leg::Walk {
                        from: *from,
                        to: *to,
                        distance_m: route.meters,
                        start_snap_m: *start_snap_m,
                        end_snap_m: *end_snap_m,
                        maneuvers: route.directions.clone(),
                        geometry: geometry.then(|| route.points.clone()),
                    });
                }
                if let Some(&(l, board, exit)) = path.rides.get(i) {
                    let line = &lines[l];
                    legs.push(Leg::Ride {
                        line: line.reference.clone(),
                        direction: line.direction().unwrap_or_default().to_owned(),
                        board: line.stops[board].name.clone(),
                        alight: line.stops[exit].name.clone(),
                        from: line.stops[board].point(),
                        to: line.stops[exit].point(),
                        stop_count: exit - board,
                    });
                }
            }
            Itinerary {
                legs,
                walking_distance_m: path.walking_m,
                transfers: path.rides.len() - 1,
            }
        })
        .collect()
}

struct Stop {
    name: String,
    lat: f64,
    lon: f64,
}

impl Stop {
    fn point(&self) -> Coordinates {
        (self.lat, self.lon)
    }
}

pub fn read_section(
    input: &mut (impl std::io::Read + std::io::Seek),
    start: u64,
    size: u64,
    coverage: &mut Coverage,
    mut emit: impl FnMut(Line),
) -> Result<()> {
    use crate::poi::{Field, bytes, next};
    use std::io::SeekFrom;
    const ROUTE_TYPE_FIELD: u64 = 3;
    let mut strings = Vec::new();
    input.seek(SeekFrom::Start(start))?;
    while let Some((field, value)) = next(input, start + size, None)? {
        if let Field::Block(pos, len) = value {
            if field == 9 {
                while let Some((field, value)) = next(input, pos + len, None)? {
                    if let Field::Block(offset, size) = value {
                        if field == 1 {
                            strings.push(String::from_utf8(bytes(input, size)?)?);
                        }
                        input.seek(SeekFrom::Start(offset + size))?;
                    }
                }
            }
            input.seek(SeekFrom::Start(pos + len))?;
        }
    }
    input.seek(SeekFrom::Start(start))?;
    while let Some((field, value)) = next(input, start + size, None)? {
        let Field::Block(pos, len) = value else {
            continue;
        };
        if field != 3 {
            input.seek(SeekFrom::Start(pos + len))?;
            continue;
        }
        while let Some((field, value)) = next(input, pos + len, None)? {
            let Field::Block(offset, size) = value else {
                continue;
            };
            if field != 6 {
                input.seek(SeekFrom::Start(offset + size))?;
                continue;
            }
            let route = bytes(input, size)?;
            let (mut x, mut y) = (0, 0);
            let mut reference = "";
            let mut mode = None;
            let mut stops = Vec::new();
            let (mut has_stops, mut has_schedule) = (false, false);
            for field in fields(&route) {
                match field? {
                    (ROUTE_TYPE_FIELD, Value::Number(n)) => {
                        mode = strings
                            .get(usize::try_from(n)?)
                            .map(String::as_str)
                            .filter(|s| !s.is_empty())
                    }
                    (5, Value::Bytes(s)) => reference = std::str::from_utf8(s)?,
                    (15, Value::Bytes(stop)) => {
                        has_stops = true;
                        let mut name = "";
                        for field in fields(stop) {
                            match field? {
                                (2, Value::Number(n)) => x += crate::poi::signed(n)?,
                                (3, Value::Number(n)) => y += crate::poi::signed(n)?,
                                (6, Value::Number(n)) => {
                                    name = strings
                                        .get(usize::try_from(n)?)
                                        .map(String::as_str)
                                        .unwrap_or("")
                                }
                                _ => {}
                            }
                        }
                        const SCALE: i64 = 1 << 24;
                        anyhow::ensure!(
                            (0..SCALE).contains(&x) && (0..SCALE).contains(&y),
                            "invalid transit stop position"
                        );
                        stops.push(Stop {
                            name: name.to_owned(),
                            lon: x as f64 / SCALE as f64 * 360.0 - 180.0,
                            lat: (std::f64::consts::PI * (1.0 - 2.0 * y as f64 / SCALE as f64))
                                .sinh()
                                .atan()
                                .to_degrees(),
                        });
                    }
                    (18, Value::Bytes(_)) => has_schedule = true,
                    _ => {}
                }
            }
            coverage.routes += 1;
            coverage.with_stops += usize::from(has_stops);
            coverage.with_schedule += usize::from(has_schedule);
            if !reference.is_empty() && stops.len() >= 2 {
                emit(Line {
                    reference: reference.to_owned(),
                    mode: mode.map(str::to_owned),
                    stops,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_nearby_stops_and_groups_matching_lines() {
        let line = |reference: &str, mode: &str, stops: &[(&str, f64)]| Line {
            reference: reference.into(),
            mode: Some(mode.into()),
            stops: stops
                .iter()
                .map(|&(name, lon)| Stop {
                    name: name.into(),
                    lat: 53.0,
                    lon,
                })
                .collect(),
        };
        let lines = [
            line("U3", "subway", &[("Station", 9.001), ("Park", 9.1)]),
            line("10", "bus", &[("Station", 9.0), ("East", 9.1)]),
            line("10", "bus", &[("Station", 9.0), ("East", 9.1)]),
            line("10", "bus", &[("Station", 9.0), ("West", 8.9)]),
            line("10", "bus", &[("West", 8.9), ("Station", 9.0)]),
        ];
        let hits = nearby_stops(&lines, (53.0, 9.0), 100.0, &TypeFilters::default());
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].distance_m, 0.0);
        assert_eq!(hits[0].place.name, "Station");
        assert_eq!(hits[1].place.name, "Station");
        assert!(hits[1].distance_m > 0.0);
        assert_eq!(
            hits[0]
                .place
                .lines
                .iter()
                .map(|line| (
                    line.line.as_str(),
                    line.direction.as_deref(),
                    line.terminates_here
                ))
                .collect::<Vec<_>>(),
            [
                ("10", Some("East"), false),
                ("10", Some("Station"), true),
                ("10", Some("West"), false)
            ]
        );
        let filters = TypeFilters {
            exclude: vec!["bus".into()],
            ..Default::default()
        };
        let hits = nearby_stops(&lines, (53.0, 9.0), 100.0, &filters);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].place.lines.first().unwrap().line, "U3");
        assert!(nearby_stops(&lines, (53.0, 9.0), 1.0, &filters).is_empty());
    }

    #[test]
    fn finds_a_route_requiring_two_transfers() {
        let lines: Vec<_> = (0..3)
            .map(|i| Line {
                reference: i.to_string(),
                mode: Some(if i == 1 { "bus" } else { "subway" }.into()),
                stops: (i..=i + 1)
                    .map(|j| Stop {
                        name: format!("Stop {j}"),
                        lat: 53.0,
                        lon: 9.0 + f64::from(j) / 10.0,
                    })
                    .collect(),
            })
            .collect();
        let (start, end) = ((53.0, 9.0), (53.0, 9.3));
        let walk = |_, targets: &[Coordinates], _| vec![None; targets.len()];
        let all = TypeFilters::default();
        let subway = TypeFilters {
            include: Some(vec!["subway".into()]),
            ..Default::default()
        };
        let routes = itineraries(&lines, start, end, false, &all, walk);
        assert!(itineraries(&lines, start, end, false, &subway, walk).is_empty());
        assert_eq!(routes[0].transfers, 2);
        assert_eq!(routes[0].legs.len(), 3);
        assert!(itineraries(&lines, end, start, false, &all, walk).is_empty());
        assert!(itineraries(&lines, (53.0, 9.001), end, false, &all, walk).is_empty());
        let mut lines = lines;
        lines[1].stops[0].lon += 0.001;
        assert!(itineraries(&lines, start, end, false, &all, walk).is_empty());
        let routes = itineraries(&lines, start, end, false, &all, |a, b, _| {
            b.iter()
                .map(|&b| {
                    Some(RoadRoute {
                        estimated_duration_s: None,
                        meters: gap(a, b),
                        points: vec![a, b],
                        directions: Vec::new(),
                    })
                })
                .collect()
        });
        assert_eq!(routes[0].transfers, 2);
        assert!(matches!(routes[0].legs[1], Leg::Walk { distance_m, .. } if distance_m > 60.0));
    }

    #[test]
    fn counts_routes_separately_from_stop_and_schedule_fields() {
        let mut coverage = Coverage::default();
        let section = [26, 9, 50, 5, 122, 0, 146, 1, 0, 50, 0];
        read_section(
            &mut std::io::Cursor::new(section),
            0,
            section.len() as u64,
            &mut coverage,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            (coverage.routes, coverage.with_stops, coverage.with_schedule),
            (2, 1, 1)
        );
    }
}
