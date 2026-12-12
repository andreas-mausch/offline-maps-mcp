use crate::poi::{Value, fields};
use anyhow::Result;

#[derive(Default)]
pub struct Coverage {
    pub routes: usize,
    pub with_stops: usize,
    pub with_schedule: usize,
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
