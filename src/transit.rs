use crate::poi::{Value, fields};
use anyhow::Result;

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
    stops: Vec<Stop>,
}

pub fn multiple_transfers(lines: &[Line], start: (f64, f64), end: (f64, f64)) -> Option<String> {
    use std::collections::{HashMap, HashSet, VecDeque};
    let mut by_name = HashMap::<_, Vec<_>>::new();
    let mut queue = VecDeque::new();
    let mut seen = HashSet::new();
    for (l, line) in lines.iter().enumerate() {
        for (i, stop) in line
            .stops
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.name.is_empty())
        {
            by_name.entry(stop.name.as_str()).or_default().push((l, i));
            if crate::distance(start.0, start.1, stop.lat, stop.lon) <= MAX_ENDPOINT_METERS {
                queue.push_back((l, i, Vec::new()));
                seen.insert((l, i));
            }
        }
    }
    while let Some((l, board, legs)) = queue.pop_front() {
        let line = &lines[l];
        for (exit, stop) in line
            .stops
            .iter()
            .enumerate()
            .skip(board + 1)
            .filter(|(_, s)| !s.name.is_empty())
        {
            if crate::distance(end.0, end.1, stop.lat, stop.lon) <= MAX_ENDPOINT_METERS {
                let mut legs = legs;
                legs.push((l, board, exit));
                let mut result = Vec::new();
                for (id, board, exit) in legs {
                    let line = &lines[id];
                    result.push(format!(
                        "Line {} towards {}: board at {}, alight at {}.",
                        line.reference,
                        line.stops.last()?.name,
                        line.stops[board].name,
                        line.stops[exit].name
                    ));
                }
                result.push("Service times and walking paths not checked.".into());
                return Some(result.join("\n"));
            }
            for &(next, index) in &by_name[stop.name.as_str()] {
                let target = &lines[next].stops[index];
                if next != l
                    && crate::distance(stop.lat, stop.lon, target.lat, target.lon)
                        <= MAX_TRANSFER_METERS
                    && seen.insert((next, index))
                {
                    let mut path = legs.clone();
                    path.push((l, board, exit));
                    queue.push_back((next, index, path));
                }
            }
        }
    }
    None
}

pub fn one_transfer(lines: &[Line], start: (f64, f64), end: (f64, f64)) -> Option<String> {
    let mut arrivals = std::collections::HashMap::<_, Vec<_>>::new();
    let near = |stop: &Stop, target: (f64, f64)| {
        let d = crate::distance(target.0, target.1, stop.lat, stop.lon);
        (d <= MAX_ENDPOINT_METERS && !stop.name.is_empty()).then_some(d)
    };
    for (line_id, line) in lines.iter().enumerate() {
        let mut board: Option<(f64, usize)> = None;
        for (i, stop) in line.stops.iter().enumerate() {
            if let Some((distance, j)) = board
                && !stop.name.is_empty()
            {
                arrivals
                    .entry(stop.name.as_str())
                    .or_default()
                    .push((distance, line_id, j, i));
            }
            if let Some(d) = near(stop, start)
                && board.is_none_or(|(old, _)| d < old)
            {
                board = Some((d, i));
            }
        }
    }
    type Candidate = ((f64, usize), usize, usize, usize, usize, usize, usize);
    let mut best: Option<Candidate> = None;
    for (line_id, line) in lines.iter().enumerate() {
        let mut exit: Option<(f64, usize)> = None;
        for (i, stop) in line.stops.iter().enumerate().rev() {
            if let Some((distance, j)) = exit
                && !stop.name.is_empty()
            {
                for &(approach, first, board, transfer) in
                    arrivals.get(stop.name.as_str()).into_iter().flatten()
                {
                    if first == line_id {
                        continue;
                    }
                    let previous = &lines[first].stops[transfer];
                    let gap = crate::distance(previous.lat, previous.lon, stop.lat, stop.lon);
                    if gap > MAX_TRANSFER_METERS {
                        continue;
                    }
                    let score = (approach + distance + gap, transfer - board + j - i);
                    if best.is_none_or(|(old, ..)| score < old) {
                        best = Some((score, first, board, transfer, line_id, i, j));
                    }
                }
            }
            if let Some(d) = near(stop, end)
                && exit.is_none_or(|(old, _)| d < old)
            {
                exit = Some((d, i));
            }
        }
    }
    let (_, first, board, transfer, second, change, exit) = best?;
    let (a, b) = (&lines[first], &lines[second]);
    let from = &a.stops[transfer];
    let to = &b.stops[change];
    let gap = crate::distance(from.lat, from.lon, to.lat, to.lon);
    Some(format!(
        "Line {} towards {}: board at {}, alight at {}. Transfer to line {} towards {} at {}, alight at {}. Transfer gap: {gap:.0} m straight-line. Service times not checked.",
        a.reference,
        a.stops.last()?.name,
        a.stops[board].name,
        a.stops[transfer].name,
        b.reference,
        b.stops.last()?.name,
        b.stops[change].name,
        b.stops[exit].name
    ))
}

struct Stop {
    name: String,
    lat: f64,
    lon: f64,
}

pub fn read_lines(section: &[u8], lines: &mut Vec<Line>) -> Result<()> {
    let mut strings = Vec::new();
    for field in fields(section) {
        if let (9, Value::Bytes(table)) = field? {
            for field in fields(table) {
                if let (1, Value::Bytes(s)) = field? {
                    strings.push(std::str::from_utf8(s)?);
                }
            }
        }
    }
    for field in fields(section) {
        let (3, Value::Bytes(routes)) = field? else {
            continue;
        };
        for field in fields(routes) {
            let (6, Value::Bytes(route)) = field? else {
                continue;
            };
            let (mut x, mut y) = (0, 0);
            let mut reference = "";
            let mut stops = Vec::new();
            for field in fields(route) {
                match field? {
                    (5, Value::Bytes(s)) => reference = std::str::from_utf8(s)?,
                    (15, Value::Bytes(stop)) => {
                        let mut name = "";
                        for field in fields(stop) {
                            match field? {
                                (2, Value::Number(n)) => x += crate::poi::signed(n)?,
                                (3, Value::Number(n)) => y += crate::poi::signed(n)?,
                                (6, Value::Number(n)) => {
                                    name = strings.get(usize::try_from(n)?).copied().unwrap_or("")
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
                    _ => {}
                }
            }
            if !reference.is_empty() && stops.len() >= 2 {
                lines.push(Line {
                    reference: reference.to_owned(),
                    stops,
                });
            }
        }
    }
    Ok(())
}

pub fn direct(lines: &[Line], start: (f64, f64), end: (f64, f64)) -> Option<String> {
    let mut best: Option<(f64, &Line, usize, usize)> = None;
    for line in lines {
        let mut board: Option<(f64, usize)> = None;
        for (i, stop) in line.stops.iter().enumerate() {
            let exit = crate::distance(end.0, end.1, stop.lat, stop.lon);
            if let Some((approach, j)) = board
                && exit <= MAX_ENDPOINT_METERS
                && !stop.name.is_empty()
            {
                let score = approach + exit;
                if best.is_none_or(|(old, _, _, _)| score < old) {
                    best = Some((score, line, j, i));
                }
            }
            let approach = crate::distance(start.0, start.1, stop.lat, stop.lon);
            if approach <= MAX_ENDPOINT_METERS
                && !stop.name.is_empty()
                && board.is_none_or(|(old, _)| approach < old)
            {
                board = Some((approach, i));
            }
        }
    }
    let (_, line, j, i) = best?;
    Some(format!(
        "Line {} towards {}: board at {}, alight at {} ({} stops). Service times not checked.",
        line.reference,
        line.stops.last()?.name,
        line.stops[j].name,
        line.stops[i].name,
        i - j
    ))
}

impl Coverage {
    pub fn read(&mut self, section: &[u8]) -> Result<()> {
        for field in fields(section) {
            let (3, Value::Bytes(routes)) = field? else {
                continue;
            };
            for field in fields(routes) {
                let (6, Value::Bytes(route)) = field? else {
                    continue;
                };
                let (mut stops, mut schedule) = (false, false);
                for field in fields(route) {
                    match field? {
                        (15, Value::Bytes(_)) => stops = true,
                        (18, Value::Bytes(_)) => schedule = true,
                        _ => {}
                    }
                }
                self.routes += 1;
                self.with_stops += usize::from(stops);
                self.with_schedule += usize::from(schedule);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_route_requiring_two_transfers() {
        let lines: Vec<_> = (0..3)
            .map(|i| Line {
                reference: i.to_string(),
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
        assert!(direct(&lines, start, end).is_none());
        assert!(one_transfer(&lines, start, end).is_none());
        let route = multiple_transfers(&lines, start, end).unwrap();
        assert_eq!(route.matches("board at").count(), 3);
        assert!(multiple_transfers(&lines, end, start).is_none());
    }

    #[test]
    fn changes_at_a_shared_stop_in_travel_order() {
        let stop = |name: &str, lon| Stop {
            name: name.into(),
            lat: 53.0,
            lon,
        };
        let mut lines = [
            Line {
                reference: "A".into(),
                stops: vec![stop("Start", 9.0), stop("Change", 9.1)],
            },
            Line {
                reference: "B".into(),
                stops: vec![stop("Change", 9.101), stop("End", 9.2)],
            },
        ];
        let route = one_transfer(&lines, (53.0, 9.0), (53.0, 9.2)).unwrap();
        assert!(route.contains("Transfer to line B"), "{route}");
        assert!(
            route.contains("Transfer gap: 67 m straight-line"),
            "{route}"
        );
        assert!(one_transfer(&lines, (53.0, 9.2), (53.0, 9.0)).is_none());
        lines[1].stops[0].lon = 9.103;
        assert!(one_transfer(&lines, (53.0, 9.0), (53.0, 9.2)).is_none());
    }

    #[test]
    fn counts_routes_separately_from_stop_and_schedule_fields() {
        let mut coverage = Coverage::default();
        coverage
            .read(&[26, 9, 50, 5, 122, 0, 146, 1, 0, 50, 0])
            .unwrap();
        assert_eq!(
            (coverage.routes, coverage.with_stops, coverage.with_schedule),
            (2, 1, 1)
        );
    }
}
