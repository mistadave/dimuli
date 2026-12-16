//! Geographic and solar calculations for location suggestions.

use std::collections::BTreeMap;

use super::GeoPoint;

/// Mean radius of the Earth in metres.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Great-circle distance in metres. Returns NaN for coordinates outside geographic bounds.
pub fn haversine_m(a: GeoPoint, b: GeoPoint) -> f64 {
    if !valid_point(a) || !valid_point(b) {
        return f64::NAN;
    }
    let lat_delta = (b.lat - a.lat).to_radians() * 0.5;
    let lon_delta = (b.lon - a.lon + 180.0).rem_euclid(360.0) - 180.0;
    let term = lat_delta.sin().powi(2)
        + a.lat.to_radians().cos()
            * b.lat.to_radians().cos()
            * (lon_delta.to_radians() * 0.5).sin().powi(2);
    2.0 * EARTH_RADIUS_M * term.clamp(0.0, 1.0).sqrt().asin()
}

pub(crate) fn valid_point(point: GeoPoint) -> bool {
    (-90.0..=90.0).contains(&point.lat) && (-180.0..=180.0).contains(&point.lon)
}

/// Greedily groups points by distance in metres from the nearest cluster centroid.
///
/// Pass points in time order. Groups are ordered by first member, and members are original
/// input indices in ascending order. Invalid points are omitted. A non-positive or non-finite
/// radius leaves each valid point in its own group.
pub fn cluster_places(points: &[GeoPoint], radius_m: f64) -> Vec<Vec<usize>> {
    let valid = points
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, point)| valid_point(*point));
    if !radius_m.is_finite() || radius_m <= 0.0 {
        return valid.map(|(index, _)| vec![index]).collect();
    }
    let mut grid = Grid::new(radius_m);
    let mut clusters: Vec<Cluster> = Vec::new();
    for (index, point) in valid {
        let next = grid.nearest(point, &clusters);
        if let Some((id, cluster)) =
            next.and_then(|id| clusters.get_mut(id).map(|group| (id, group)))
        {
            let old_cell = grid.cell(cluster.centroid);
            cluster.add(index, point);
            let new_cell = grid.cell(cluster.centroid);
            if old_cell != new_cell {
                grid.remove(old_cell, id);
                grid.cells.entry(new_cell).or_default().push(id);
            }
        } else {
            grid.cells
                .entry(grid.cell(point))
                .or_default()
                .push(clusters.len());
            clusters.push(Cluster::new(index, point));
        }
    }
    clusters
        .into_iter()
        .map(|cluster| cluster.members)
        .collect()
}

type Cell = (i64, i64);

struct Grid {
    step: f64,
    radius_m: f64,
    cells: BTreeMap<Cell, Vec<usize>>,
}

impl Grid {
    fn new(radius_m: f64) -> Self {
        Self {
            step: (0.009 * (radius_m / 1000.0)).clamp(1e-10, 180.0),
            radius_m,
            cells: BTreeMap::new(),
        }
    }

    fn band(&self, lat: f64) -> i64 {
        ((lat + 90.0) / self.step).floor() as i64
    }

    fn columns(&self, row: i64) -> i64 {
        let centre = ((row as f64 + 0.5) * self.step - 90.0).min(90.0);
        (360.0 * centre.to_radians().cos().max(0.01) / self.step)
            .floor()
            .clamp(1.0, i64::MAX as f64) as i64
    }

    fn column(&self, lon: f64, count: i64) -> i64 {
        (((lon + 180.0).rem_euclid(360.0) / 360.0 * count as f64).floor() as i64)
            .clamp(0, count - 1)
    }

    fn cell(&self, point: GeoPoint) -> Cell {
        let row = self.band(point.lat);
        (row, self.column(point.lon, self.columns(row)))
    }

    fn remove(&mut self, cell: Cell, id: usize) {
        if let Some(ids) = self.cells.get_mut(&cell) {
            ids.retain(|&candidate| candidate != id);
            if ids.is_empty() {
                self.cells.remove(&cell);
            }
        }
    }

    fn nearest(&self, point: GeoPoint, groups: &[Cluster]) -> Option<usize> {
        let angle = (self.radius_m / EARTH_RADIUS_M).min(std::f64::consts::PI);
        let delta_lat = angle.to_degrees();
        let min_row = self.band((point.lat - delta_lat).max(-90.0));
        let max_row = self.band((point.lat + delta_lat).min(90.0));
        // Search the neighboring columns overlapping the spherical cap. Close to a pole this
        // can span more than one column on either side, or wrap through both ends of a row.
        let delta_lon = if point.lat.abs() + delta_lat >= 90.0 {
            180.0
        } else {
            (angle.sin() / point.lat.to_radians().cos())
                .clamp(0.0, 1.0)
                .asin()
                .to_degrees()
        };
        (min_row..=max_row)
            .flat_map(|row| self.row_ranges(row, point.lon, delta_lon))
            .flat_map(|(start, end)| self.cells.range(start..=end).flat_map(|(_, ids)| ids))
            .filter_map(|&id| {
                let distance = haversine_m(point, groups.get(id)?.centroid);
                (distance <= self.radius_m).then_some((distance, id))
            })
            .min_by(|(da, ia), (db, ib)| da.total_cmp(db).then_with(|| ia.cmp(ib)))
            .map(|(_, id)| id)
    }

    fn row_ranges(&self, row: i64, lon: f64, delta: f64) -> impl Iterator<Item = (Cell, Cell)> {
        let count = self.columns(row);
        let edge = count - 1;
        let first = self.column(lon - delta, count);
        let last = self.column(lon + delta, count);
        let (head, tail) = if delta >= 180.0 {
            ((0, edge), None)
        } else if first > last {
            ((first, edge), Some((0, last)))
        } else {
            ((first, last), None)
        };
        std::iter::once(head)
            .chain(tail)
            .map(move |(start, end)| ((row, start), (row, end)))
    }
}

struct Cluster {
    members: Vec<usize>,
    centroid: GeoPoint,
    vector_sum: [f64; 3],
}

impl Cluster {
    fn new(index: usize, point: GeoPoint) -> Self {
        Self {
            members: vec![index],
            centroid: point,
            vector_sum: unit_vector(point),
        }
    }

    fn add(&mut self, index: usize, point: GeoPoint) {
        self.members.push(index);
        for (sum, addend) in self.vector_sum.iter_mut().zip(unit_vector(point)) {
            *sum += addend;
        }
        if let Some(centroid) = point_from_vector(self.vector_sum) {
            self.centroid = centroid;
        }
    }
}

pub(crate) fn spherical_centroid(points: impl IntoIterator<Item = GeoPoint>) -> Option<GeoPoint> {
    let vector =
        points
            .into_iter()
            .filter(|point| valid_point(*point))
            .fold([0.0; 3], |mut sum, point| {
                for (axis, value) in sum.iter_mut().zip(unit_vector(point)) {
                    *axis += value;
                }
                sum
            });
    point_from_vector(vector)
}

fn point_from_vector([x, y, z]: [f64; 3]) -> Option<GeoPoint> {
    let horizontal = x.hypot(y);
    (horizontal.hypot(z) > f64::EPSILON).then(|| GeoPoint {
        lat: z.atan2(horizontal).to_degrees(),
        lon: y.atan2(x).to_degrees(),
    })
}

fn unit_vector(point: GeoPoint) -> [f64; 3] {
    let (lat_sin, lat_cos) = point.lat.to_radians().sin_cos();
    let (lon_sin, lon_cos) = point.lon.to_radians().sin_cos();
    [lat_cos * lon_cos, lat_cos * lon_sin, lat_sin]
}

/// Geometric solar elevation in degrees at the given Unix UTC instant in milliseconds.
///
/// Uses the NOAA approximation without atmospheric refraction. Invalid coordinates return NaN.
pub fn sun_elevation_deg(utc_ms: i64, at: GeoPoint) -> f32 {
    if !valid_point(at) {
        return f32::NAN;
    }
    const DAY_MS: i64 = 86_400_000;
    let day = utc_ms as f64 / DAY_MS as f64 + 2_440_587.5;
    let centuries = (day - 2_451_545.0) / 36_525.0;
    let (declination, equation_of_time) = solar_parameters(centuries);
    let utc_minute = utc_ms.rem_euclid(DAY_MS) as f64 / 60_000.0;
    let hour_angle = ((utc_minute + equation_of_time + 4.0 * at.lon) / 4.0 - 180.0).to_radians();
    let (lat_sin, lat_cos) = at.lat.to_radians().sin_cos();
    let elevation_sin =
        lat_sin * declination.sin() + lat_cos * declination.cos() * hour_angle.cos();
    elevation_sin.clamp(-1.0, 1.0).asin().to_degrees() as f32
}

fn solar_parameters(t: f64) -> (f64, f64) {
    let mean_lon = (280.46646 + t * (36_000.769_83 + t * 0.0003032)).rem_euclid(360.0);
    let mean_anomaly = (357.52911 + t * (35_999.050_29 - 0.0001537 * t)).to_radians();
    let eccentricity = 0.016708634 - t * (0.000042037 + 0.0000001267 * t);
    let centre = mean_anomaly.sin() * (1.914602 - t * (0.004817 + 0.000014 * t))
        + (2.0 * mean_anomaly).sin() * (0.019993 - 0.000101 * t)
        + 0.000289 * (3.0 * mean_anomaly).sin();
    let omega = (125.04 - 1934.136 * t).to_radians();
    let apparent_lon = (mean_lon + centre - 0.00569 - 0.00478 * omega.sin()).to_radians();
    let mean_obliquity =
        23.0 + (26.0 + (21.448 - t * (46.815 + t * (0.00059 - 0.001813 * t))) / 60.0) / 60.0;
    let obliquity = (mean_obliquity + 0.00256 * omega.cos()).to_radians();
    let declination = (obliquity.sin() * apparent_lon.sin()).asin();
    let y = (obliquity * 0.5).tan().powi(2);
    let lon = mean_lon.to_radians();
    let equation_of_time = y * (2.0 * lon).sin() - 2.0 * eccentricity * mean_anomaly.sin()
        + 4.0 * eccentricity * y * mean_anomaly.sin() * (2.0 * lon).cos()
        - 0.5 * y.powi(2) * (4.0 * lon).sin()
        - 1.25 * eccentricity.powi(2) * (2.0 * mean_anomaly).sin();
    (declination, 4.0 * equation_of_time.to_degrees())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::Date;

    const ZURICH: GeoPoint = GeoPoint {
        lat: 47.3769,
        lon: 8.5417,
    };

    fn east_of_origin(metres: f64) -> GeoPoint {
        GeoPoint {
            lat: 0.0,
            lon: (metres / EARTH_RADIUS_M).to_degrees(),
        }
    }

    #[test]
    fn haversine_zurich_bern_is_95_point_49_km() {
        let bern = GeoPoint {
            lat: 46.9480,
            lon: 7.4474,
        };
        assert!((haversine_m(ZURICH, bern) - 95_490.0).abs() < 100.0);
        assert!(haversine_m(ZURICH, ZURICH).abs() < 1e-6);
    }

    #[test]
    fn cluster_places_joins_points_within_the_radius() {
        let origin = east_of_origin(0.0);
        assert_eq!(
            cluster_places(&[origin, east_of_origin(999.0)], 1000.0),
            [vec![0, 1]]
        );
        assert_eq!(
            cluster_places(&[origin, east_of_origin(1001.0)], 1000.0),
            [vec![0], vec![1]]
        );
    }

    #[test]
    fn cluster_places_does_not_chain() {
        let points = [0.0, 900.0, 1800.0].map(east_of_origin);
        assert_eq!(cluster_places(&points, 1000.0), [vec![0, 1], vec![2]]);
    }

    #[test]
    fn cluster_places_handles_the_antimeridian_and_poles() {
        let antimeridian = [179.998, -179.998].map(|lon| GeoPoint { lat: 0.0, lon });
        assert_eq!(cluster_places(&antimeridian, 1000.0), [vec![0, 1]]);
        let pole = [-170.0, 15.0].map(|lon| GeoPoint { lat: 89.999, lon });
        assert_eq!(cluster_places(&pole, 1000.0), [vec![0, 1]]);
    }

    #[test]
    fn cluster_places_is_deterministic() {
        let points = [0.0, 1500.0, 751.0, 0.0].map(east_of_origin);
        let expected = [vec![0, 3], vec![1, 2]];
        assert_eq!(cluster_places(&points, 1000.0), expected);
        assert_eq!(cluster_places(&points, 1000.0), expected);
        assert!(cluster_places(&[], 1000.0).is_empty());
    }

    #[test]
    fn cluster_places_reindexes_a_moving_centroid() {
        let points = [500.0, 1400.0, 1850.0, 2100.0].map(east_of_origin);
        assert_eq!(cluster_places(&points, 1000.0), [vec![0, 1, 2, 3]]);
    }

    #[test]
    fn cluster_places_ignores_invalid_coordinates() {
        let invalid = GeoPoint {
            lat: f64::NAN,
            lon: 0.0,
        };
        assert_eq!(cluster_places(&[invalid, ZURICH], 1000.0), [vec![1]]);
        assert!(haversine_m(invalid, ZURICH).is_nan());
    }

    #[test]
    fn sun_elevation_matches_the_reference_table() {
        let vectors = [
            (ZURICH, 6, 21, 12, 65.20),
            (ZURICH, 12, 21, 12, 18.72),
            (ZURICH, 6, 21, 19, 2.82),
            (ZURICH, 6, 21, 0, -18.81),
            (GeoPoint { lat: 0.0, lon: 0.0 }, 3, 20, 12, 88.14),
            (
                GeoPoint {
                    lat: -33.8688,
                    lon: 151.2093,
                },
                12,
                21,
                2,
                79.46,
            ),
        ];
        for (at, month, day, hour, expected) in vectors {
            let date = Date::new(2026, month, day).unwrap();
            let utc_ms = (date.days() * 24 + hour) * 3_600_000;
            let observed = sun_elevation_deg(utc_ms, at);
            let error = observed - expected;
            println!("{month:02}-{day:02} {hour:02}:00 UTC: {observed:.5}°, delta {error:+.5}°");
            assert!(
                error.abs() < 0.3,
                "{at:?} {date:?} {hour}:00: {observed} vs {expected}"
            );
        }
    }

    #[test]
    fn sun_elevation_with_nan_input_does_not_panic() {
        assert!(
            !sun_elevation_deg(
                0,
                GeoPoint {
                    lat: f64::NAN,
                    lon: 0.0
                }
            )
            .is_finite()
        );
    }
}
