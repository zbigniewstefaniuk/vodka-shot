const IDENTITY_DOMAIN: &[u8] = b"pengvin-benchmark-route-v1\0dense-city-v1\0";
const MEASURED: &str = "measured";
const COOLDOWN: &str = "cooldown";
const PITCH_LIMIT: f32 = 89.0;
const TANGENT_CAP: f32 = 3.0;

#[derive(Debug, Clone, PartialEq)]
struct Waypoint {
    at: [f32; 3],
    heading: f32,
    pitch: f32,
    seconds: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Route {
    pub(super) name: String,
    pub(super) player: [f32; 3],
    pub(super) measured_from: f32,
    pub(super) measured_until: f32,
    pub(super) length: f32,
    waypoints: Vec<Waypoint>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pose {
    pub(super) at: [f32; 3],
    pub(super) heading: f32,
    pub(super) pitch: f32,
    pub(super) velocity: [f32; 3],
}

pub(super) fn identity(text: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(IDENTITY_DOMAIN);
    hasher.update(text.replace("\r\n", "\n").as_bytes());
    hasher.finalize().to_hex().to_string()
}

impl Route {
    pub(super) fn parse(text: &str) -> Result<Route, String> {
        let mut name = None;
        let mut player = None;
        let mut waypoints = Vec::new();
        let mut marks = Vec::new();
        let mut elapsed = 0.0f32;
        for (number, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let bad = |why: &str| format!("line {}: {why}: {line}", number + 1);
            let words: Vec<&str> = line.split_whitespace().collect();
            let (label, rest) = words.split_first().ok_or_else(|| bad("empty"))?;
            if *label == "area" {
                let [area] = rest else { return Err(bad("want area NAME")) };
                if name.is_some() || player.is_some() || !waypoints.is_empty() {
                    return Err(bad("one area per route, named on the first line"));
                }
                name = Some((*area).to_owned());
                continue;
            }
            let values: Vec<f32> = rest
                .iter()
                .map(|word| word.parse::<f32>().ok().filter(|value| value.is_finite()))
                .collect::<Option<_>>()
                .ok_or_else(|| bad("not numbers after the name"))?;
            if *label == "player" {
                let [x, y, z] = values[..] else { return Err(bad("want player x y z")) };
                if player.replace([x, y, z]).is_some() {
                    return Err(bad("a second player line"));
                }
                continue;
            }
            let [x, y, z, heading, pitch, seconds] = values[..] else {
                return Err(bad("want name x y z heading pitch seconds"));
            };
            if !(-PITCH_LIMIT..=PITCH_LIMIT).contains(&pitch) {
                return Err(bad("pitch outside -89..89 degrees"));
            }
            if seconds < 0.0 || (!waypoints.is_empty() && seconds <= 0.0) {
                return Err(bad("a leg takes more than 0 seconds, the first line 0 or more"));
            }
            elapsed += seconds;
            if *label == MEASURED || *label == COOLDOWN {
                marks.push((*label, elapsed));
            }
            waypoints.push(Waypoint { at: [x, y, z], heading, pitch, seconds });
        }
        let name = name.ok_or("no area line")?;
        let player = player.ok_or("no player line")?;
        if waypoints.len() < 2 {
            return Err("fewer than two waypoints".into());
        }
        let [(MEASURED, measured_from), (COOLDOWN, measured_until)] = marks[..] else {
            return Err("want one measured line, then one cooldown line".into());
        };
        if measured_from >= measured_until || measured_until >= elapsed {
            return Err("the measured part must end before the route does".into());
        }
        Ok(Route { name, player, measured_from, measured_until, length: elapsed, waypoints })
    }

    pub(super) fn pose(&self, t: f32) -> Pose {
        let waypoints = &self.waypoints;
        let mut left = t - waypoints[0].seconds;
        if left < 0.0 {
            return still(&waypoints[0]);
        }
        for leg in 0..waypoints.len() - 1 {
            let span = waypoints[leg + 1].seconds;
            if left < span {
                return self.between(leg, left / span);
            }
            left -= span;
        }
        still(&waypoints[waypoints.len() - 1])
    }

    fn between(&self, leg: usize, f: f32) -> Pose {
        let (from, to) = (&self.waypoints[leg], &self.waypoints[leg + 1]);
        let span = to.seconds;
        let p = values(from, from.heading);
        let q = values(to, from.heading);
        let m = self.tangent(leg);
        let n = self.tangent(leg + 1);
        let (f2, f3) = (f * f, f * f * f);
        let value = |k: usize| {
            (2.0 * f3 - 3.0 * f2 + 1.0) * p[k]
                + (f3 - 2.0 * f2 + f) * span * m[k]
                + (3.0 * f2 - 2.0 * f3) * q[k]
                + (f3 - f2) * span * n[k]
        };
        let rate = |k: usize| {
            (6.0 * f2 - 6.0 * f) * (p[k] - q[k]) / span
                + (3.0 * f2 - 4.0 * f + 1.0) * m[k]
                + (3.0 * f2 - 2.0 * f) * n[k]
        };
        Pose {
            at: [value(0), value(1), value(2)],
            heading: value(3),
            pitch: value(4),
            velocity: [rate(0), rate(1), rate(2)],
        }
    }

    fn tangent(&self, i: usize) -> [f32; 5] {
        let waypoints = &self.waypoints;
        if i == 0 {
            if waypoints[0].seconds > 0.0 {
                return [0.0; 5];
            }
            let (a, b) = (&waypoints[0], &waypoints[1]);
            let (p, q) = (values(a, a.heading), values(b, a.heading));
            return std::array::from_fn(|k| (q[k] - p[k]) / b.seconds);
        }
        if i + 1 == waypoints.len() {
            return [0.0; 5];
        }
        let (before, here, after) = (&waypoints[i - 1], &waypoints[i], &waypoints[i + 1]);
        let (p, c, q) = (values(before, here.heading), values(here, here.heading), values(after, here.heading));
        let (s, t) = (here.seconds, after.seconds);
        let central: [f32; 5] = std::array::from_fn(|k| (q[k] - p[k]) / (s + t));
        let leg = |a: [f32; 5], b: [f32; 5], dt: f32| speed(std::array::from_fn(|k| (b[k] - a[k]) / dt));
        let most = TANGENT_CAP * leg(p, c, s).min(leg(c, q, t));
        let fast = speed(central);
        if fast > most { central.map(|v| v * most / fast) } else { central }
    }
}

fn turn(from: f32, to: f32) -> f32 {
    (to - from + 180.0).rem_euclid(360.0) - 180.0
}

fn values(waypoint: &Waypoint, near: f32) -> [f32; 5] {
    let [x, y, z] = waypoint.at;
    [x, y, z, near + turn(near, waypoint.heading), waypoint.pitch]
}

fn speed(rates: [f32; 5]) -> f32 {
    rates[0].hypot(rates[1]).hypot(rates[2])
}

fn still(waypoint: &Waypoint) -> Pose {
    Pose { at: waypoint.at, heading: waypoint.heading, pitch: waypoint.pitch, velocity: [0.0; 3] }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CITYSWEEP: &str = include_str!("citysweep.txt");
    const SMALL: &str = "area small\nplayer 1 2 3\np0 0 0 10 0 0 0\nmeasured 10 0 10 90 -5 1\np2 20 0 10 180 0 1\ncooldown 30 0 10 -90 0 1\np4 40 0 10 0 0 1\n";

    fn citysweep() -> Route {
        Route::parse(CITYSWEEP).expect("the embedded route parses")
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn the_embedded_route_is_the_city_sweep() {
        let route = citysweep();
        assert_eq!(route.name, "citysweep");
        assert!(route.player.iter().zip([275.575, 211.598, 2.363]).all(|(&at, want)| close(at, want)));
        assert_eq!(route.waypoints.len(), 1541);
        assert!(close(route.measured_from, 8.0));
        assert!(close(route.measured_until, 184.5));
        assert!(close(route.length, 192.5));
    }

    #[test]
    fn the_route_identity_ignores_how_lines_end() {
        let lf = CITYSWEEP.replace("\r\n", "\n");
        let crlf = lf.replace('\n', "\r\n");
        assert_eq!(identity(&lf), identity(&crlf));
        assert_ne!(identity(CITYSWEEP), identity(SMALL));
        assert_eq!(identity(CITYSWEEP).len(), 64);
    }

    #[test]
    fn the_pose_passes_through_each_waypoint_and_rests_at_the_ends() {
        let route = Route::parse(SMALL).expect("parses");
        for (t, x, heading) in [(0.0, 0.0, 0.0), (1.0, 10.0, 90.0), (2.0, 20.0, 180.0), (3.0, 30.0, 270.0), (4.0, 40.0, 360.0)] {
            let pose = route.pose(t);
            assert!(close(pose.at[0], x), "x at {t}: {pose:?}");
            assert!(close(turn(pose.heading, heading), 0.0), "heading at {t}: {pose:?}");
        }
        assert_eq!(route.pose(-1.0), still(&route.waypoints[0]));
        assert_eq!(route.pose(9.0), still(&route.waypoints[4]));
        assert!(close(route.pose(1.0).pitch, -5.0));
        assert!(close(route.pose(2.0).velocity[0], 10.0));
    }

    #[test]
    fn the_city_sweep_moves_smoothly_and_fast_through_its_measured_part() {
        let route = citysweep();
        let step = 0.02f32;
        let mut t = route.measured_from;
        let mut before = route.pose(t);
        let mut metres = 0.0f32;
        while t + step <= route.measured_until {
            t += step;
            let pose = route.pose(t);
            let moved = (pose.at[0] - before.at[0]).hypot(pose.at[1] - before.at[1]);
            assert!(moved < 1.5, "a jump of {moved} m at {t} s");
            assert!(turn(before.heading, pose.heading).abs() < 2.0, "a turn at {t} s");
            assert!(pose.velocity.iter().all(|v| v.is_finite()));
            metres += moved;
            before = pose;
        }
        let mean = metres / (route.measured_until - route.measured_from);
        assert!(mean >= 32.0, "mean speed {mean} m/s");
        assert!((6000.0..=8000.0).contains(&metres), "{metres} m");
    }

    #[test]
    fn malformed_routes_are_refused_with_their_line() {
        for (text, why) in [
            ("player 1 2 3\np0 0 0 0 0 0 0\np1 1 0 0 0 0 1\n", "no area line"),
            ("area a\np0 0 0 0 0 0 0\np1 1 0 0 0 0 1\n", "no player line"),
            ("area a\nplayer 1 2 3\narea b\n", "line 3: one area per route"),
            ("area a\nplayer 1 2 3\np0 0 0 0 0 95 0\n", "line 3: pitch outside"),
            ("area a\nplayer 1 2 3\np0 0 0 0 0 0 0\np1 1 0 0 0 0 0\n", "line 4: a leg takes more"),
            ("area a\nplayer 1 x 3\n", "line 2: not numbers"),
            ("area a\nplayer 1 2 3\np0 0 0 0 0 0 0\np1 1 0 0 0 0 1\n", "want one measured line"),
            ("area a\nplayer 1 2 3\np0 0 0 0 0 0 0\ncooldown 1 0 0 0 0 1\nmeasured 2 0 0 0 0 1\np3 3 0 0 0 0 1\n", "want one measured line"),
            ("area a\nplayer 1 2 3\np0 0 0 0 0 0 0\nmeasured 1 0 0 0 0 1\ncooldown 2 0 0 0 0 1\n", "must end before"),
        ] {
            let error = Route::parse(text).expect_err(why);
            assert!(error.contains(why), "{error} lacks {why}");
        }
    }
}
