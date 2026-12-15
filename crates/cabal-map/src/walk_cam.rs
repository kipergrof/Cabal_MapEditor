//! Third-person camera for the walk test: orbit around the marker with clamped zoom and pitch.
//! The limits are editor defaults for a typical third-person MMO view. They are NOT measured from the game client;
//! tune them in the walk-mode panel.

/// All walk-mode tunables in one place (world units: one map cell = 100).
#[derive(Clone, Debug, PartialEq)]
pub struct WalkSettings {
    /// Closest / farthest camera distance from the look-at point.
    pub min_dist: f32,
    pub max_dist: f32,
    /// Camera elevation above the horizon in degrees (0 = level, 90 = straight down).
    pub min_elev_deg: f32,
    pub max_elev_deg: f32,
    /// Look-at point above the marker's feet (roughly head height).
    pub look_height: f32,
    /// Walking speed in world units per second.
    pub move_speed: f32,
    /// Collision half-width of the marker footprint.
    pub radius: f32,
    /// Marker height for drawing and the sight line.
    pub marker_height: f32,
    /// Distance and elevation used when walk mode starts.
    pub start_dist: f32,
    pub start_elev_deg: f32,
}

impl Default for WalkSettings {
    fn default() -> Self {
        WalkSettings { min_dist: 400.0, max_dist: 3500.0, min_elev_deg: 8.0, max_elev_deg: 80.0, look_height: 120.0, move_speed: 450.0, radius: 25.0, marker_height: 170.0, start_dist: 1400.0, start_elev_deg: 38.0 }
    }
}

impl WalkSettings {
    /// Makes the ranges consistent after the user typed values (min <= max, positive speed, radius below half a cell).
    pub fn sanitize(&mut self) {
        self.min_dist = self.min_dist.clamp(50.0, 60000.0);
        self.max_dist = self.max_dist.clamp(self.min_dist, 60000.0);
        self.min_elev_deg = self.min_elev_deg.clamp(0.0, 89.0);
        self.max_elev_deg = self.max_elev_deg.clamp(self.min_elev_deg, 89.5);
        self.look_height = self.look_height.clamp(0.0, 2000.0);
        self.move_speed = self.move_speed.clamp(10.0, 5000.0);
        self.radius = self.radius.clamp(0.0, 49.0);
        self.marker_height = self.marker_height.clamp(20.0, 1000.0);
    }
}

/// Mouse-drag sensitivity in radians per pixel (same as the editor orbit camera).
pub const DRAG_RAD_PER_PX: f32 = 0.0045;
/// Wheel zoom: distance is multiplied by `exp(-wheel * ZOOM_PER_UNIT)`.
pub const ZOOM_PER_UNIT: f32 = 0.002;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCam {
    /// Heading in radians; the camera looks along (sin yaw, cos yaw) on the ground plane.
    pub yaw: f32,
    pub elev_deg: f32,
    pub dist: f32,
}

impl OrbitCam {
    pub fn new(s: &WalkSettings, yaw: f32) -> OrbitCam {
        let mut c = OrbitCam { yaw, elev_deg: s.start_elev_deg, dist: s.start_dist };
        c.clamp(s);
        c
    }

    pub fn clamp(&mut self, s: &WalkSettings) {
        self.elev_deg = self.elev_deg.clamp(s.min_elev_deg, s.max_elev_deg);
        self.dist = self.dist.clamp(s.min_dist, s.max_dist);
    }

    /// Right-drag: moving right turns the view right, moving down raises the camera (like the editor orbit camera).
    pub fn drag(&mut self, dx_px: f32, dy_px: f32, s: &WalkSettings) {
        self.yaw += dx_px * DRAG_RAD_PER_PX;
        self.elev_deg += (dy_px * DRAG_RAD_PER_PX).to_degrees();
        self.clamp(s);
    }

    pub fn zoom(&mut self, wheel: f32, s: &WalkSettings) {
        self.dist *= (-wheel * ZOOM_PER_UNIT).exp();
        self.clamp(s);
    }

    /// Editor camera pitch (negative = looking down).
    pub fn pitch_rad(&self) -> f32 {
        -self.elev_deg.to_radians()
    }

    /// Camera position for a look-at point.
    pub fn eye(&self, target: [f32; 3]) -> [f32; 3] {
        let (p, y) = (self.pitch_rad(), self.yaw);
        let f = [y.sin() * p.cos(), p.sin(), y.cos() * p.cos()];
        [target[0] - f[0] * self.dist, target[1] - f[1] * self.dist, target[2] - f[2] * self.dist]
    }

    /// Unit ground-plane vectors (forward, right) in (x, z) for camera-relative WASD.
    pub fn ground_axes(&self) -> ([f32; 2], [f32; 2]) {
        ([self.yaw.sin(), self.yaw.cos()], [self.yaw.cos(), -self.yaw.sin()])
    }

    /// Movement direction (x, z) from a (forward, right) key vector, camera relative; zero when no key is down.
    pub fn move_dir(&self, forward: f32, right: f32) -> [f32; 2] {
        let (f, r) = self.ground_axes();
        let d = [f[0] * forward + r[0] * right, f[1] * forward + r[1] * right];
        let l = (d[0] * d[0] + d[1] * d[1]).sqrt();
        if l < 1e-6 { [0.0, 0.0] } else { [d[0] / l, d[1] / l] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitch_and_zoom_stay_inside_the_limits() {
        let s = WalkSettings::default();
        let mut c = OrbitCam::new(&s, 0.0);
        c.drag(0.0, 100000.0, &s);
        assert_eq!(c.elev_deg, s.max_elev_deg);
        c.drag(0.0, -100000.0, &s);
        assert_eq!(c.elev_deg, s.min_elev_deg);
        c.zoom(100000.0, &s);
        assert_eq!(c.dist, s.min_dist);
        c.zoom(-100000.0, &s);
        assert_eq!(c.dist, s.max_dist);
        // yaw is free
        c.drag(1000.0, 0.0, &s);
        assert!(c.yaw > 4.0);
    }

    #[test]
    fn start_values_are_clamped_and_eye_is_behind_and_above() {
        let s = WalkSettings { start_dist: 99999.0, start_elev_deg: 0.0, ..Default::default() };
        let c = OrbitCam::new(&s, 0.0);
        assert_eq!((c.dist, c.elev_deg), (s.max_dist, s.min_elev_deg));
        let c = OrbitCam { yaw: 0.0, elev_deg: 30.0, dist: 1000.0 };
        let e = c.eye([500.0, 100.0, 500.0]);
        // yaw 0 looks along +Z: the eye sits at lower Z and above the target
        assert!(e[2] < 500.0 && e[1] > 100.0 && (e[0] - 500.0).abs() < 1e-3);
        let d = ((e[0] - 500.0).powi(2) + (e[1] - 100.0).powi(2) + (e[2] - 500.0).powi(2)).sqrt();
        assert!((d - 1000.0).abs() < 1e-2);
    }

    #[test]
    fn wasd_follows_the_camera_heading() {
        let c = OrbitCam { yaw: std::f32::consts::FRAC_PI_2, elev_deg: 30.0, dist: 1000.0 };
        // heading +X: forward = +X, right = -Z (left-handed world, the editor camera's right vector)
        let f = c.move_dir(1.0, 0.0);
        assert!((f[0] - 1.0).abs() < 1e-5 && f[1].abs() < 1e-5);
        let r = c.move_dir(0.0, 1.0);
        assert!(r[0].abs() < 1e-5 && (r[1] + 1.0).abs() < 1e-5);
        // diagonals are normalised, no keys = no movement
        let d = c.move_dir(1.0, 1.0);
        assert!(((d[0] * d[0] + d[1] * d[1]).sqrt() - 1.0).abs() < 1e-5);
        assert_eq!(c.move_dir(0.0, 0.0), [0.0, 0.0]);
        assert_eq!(c.move_dir(1.0, -1.0).len(), 2);
    }

    #[test]
    fn sanitize_orders_the_ranges() {
        let mut s = WalkSettings { min_dist: 5000.0, max_dist: 100.0, min_elev_deg: 70.0, max_elev_deg: 10.0, radius: 90.0, move_speed: -3.0, ..Default::default() };
        s.sanitize();
        assert!(s.min_dist <= s.max_dist && s.min_elev_deg <= s.max_elev_deg && s.radius < 50.0 && s.move_speed > 0.0);
    }
}
