use crate::poi::{Value, fields};
use anyhow::Result;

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
                && exit <= 800.0
                && !stop.name.is_empty()
            {
                let score = approach + exit;
                if best.is_none_or(|(old, _, _, _)| score < old) {
                    best = Some((score, line, j, i));
                }
            }
            let approach = crate::distance(start.0, start.1, stop.lat, stop.lon);
            if approach <= 800.0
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
