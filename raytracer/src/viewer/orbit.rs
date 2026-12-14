use glam::{vec3, Vec3};

// modified code from the course's orbit-camera demo (orbit-camera/src/main.rs)

// -------------------------------------------------------------------------
// The interactive camera. `pivot` is the camera lecture's `target`; tumbling
// swings the eye around it on a sphere of radius `dist`, panning slides the
// pivot itself, and the dolly changes `dist`.
// -------------------------------------------------------------------------
pub struct OrbitCamera {
    pub pivot: Vec3, // what the camera looks at (and tumbles around)
    pub yaw: f32,    // radians around world Y; 0 puts the eye on +z
    pub pitch: f32,  // radians above the ground plane; + is up
    pub dist: f32,   // eye-to-pivot distance, world units
}

impl OrbitCamera {
    /// The home view -- same vantage point the orbit exercise hard-coded.
    pub fn home() -> Self {
        Self {
            pivot: vec3(0.0, 0.0, 0.0),
            yaw: 0.0,
            pitch: 0.57,
            dist: 13.0,
        }
    }

    /// Rebuild the eye point from (yaw, pitch, dist) -- spherical coordinates
    /// around the pivot. This is the whole trick: the mouse never moves the
    /// eye directly, it edits these three numbers.
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.pivot + self.dist * vec3(cp * sy, sp, cp * cy)
    }

    /// The camera's u (right) and v (true up) basis vectors -- built exactly
    /// like Camera::new in the lecture: w backward, u = up x w, v = w x u.
    fn basis(&self) -> (Vec3, Vec3) {
        let w = (self.eye() - self.pivot).normalize();
        let u = Vec3::Y.cross(w).normalize();
        let v = w.cross(u);
        (u, v)
    }

    /// LMB: orbit the eye around the pivot. Pitch is clamped short of the
    /// poles so the up hint (0,1,0) never becomes parallel to the view axis.
    pub fn tumble(&mut self, dx: f32, dy: f32) {
        const SENS: f32 = 0.008; // radians per pixel of mouse travel
        self.yaw -= dx * SENS;
        self.pitch = (self.pitch + dy * SENS).clamp(-1.5, 1.5);
    }

    // right drag: slides the pivot in the camera's u-v plane, scaled by dist so it keeps up at any zoom
    pub fn pan(&mut self, dx: f32, dy: f32) {
        const SENS: f32 = 0.0016; // world units per pixel, per unit of dist
        let (u, v) = self.basis();
        self.pivot += (-dx * u + dy * v) * SENS * self.dist;
    }

    /// Wheel: dolly the eye along the view axis. Multiplicative, so each
    /// notch zooms the same *fraction* -- and the eye never crosses the pivot.
    pub fn dolly(&mut self, wheel: f32) {
        let step = (wheel * 0.12).clamp(-0.4, 0.4);
        self.dist = (self.dist * (1.0 - step)).clamp(2.0, 60.0);
    }
}

// not in orbit-camera, added for the viewer
impl OrbitCamera {
    // WASD: moves the pivot (and the eye with it) along the ground, the view angle stays the same
    pub fn walk(&mut self, forward: f32, right: f32, dt: f32) {
        const SPEED: f32 = 0.5; // fraction of dist per second
        let (sy, cy) = self.yaw.sin_cos();
        let ahead = vec3(-sy, 0.0, -cy);
        let side = vec3(cy, 0.0, -sy);
        self.pivot += (forward * ahead + right * side) * SPEED * self.dist * dt;
    }

    // inverse of eye(): yaw, pitch and dist from an eye position, with tumble() and dolly()'s limits
    pub fn set_eye(&mut self, eye: Vec3) {
        let offset = eye - self.pivot;
        let dist = offset.length();
        if dist == 0.0 {
            return;
        }
        self.pitch = (offset.y / dist).asin().clamp(-1.5, 1.5);
        self.yaw = offset.x.atan2(offset.z);
        self.dist = dist.clamp(2.0, 60.0);
    }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn assert_vec3_eq(a: Vec3, b: Vec3) {
        const EPSILON: f32 = 1e-4;
        assert!(
            a.abs_diff_eq(b, EPSILON),
            "expected {} to equal {} (within {})",
            a, b, EPSILON
        );
    }

    #[test]
    fn walking_forward_moves_toward_the_view_on_the_ground() {
        // home view looks toward -z
        let mut cam = OrbitCamera::home();
        let offset_before = cam.eye() - cam.pivot;
        cam.walk(1.0, 0.0, 1.0);

        assert!(cam.pivot.z < 0.0);
        assert!(cam.pivot.x.abs() < 1e-4 && cam.pivot.y.abs() < 1e-4);
        // eye moved with the pivot, same angle
        assert_vec3_eq(cam.eye() - cam.pivot, offset_before);
    }

    #[test]
    fn walking_right_moves_along_u() {
        let mut cam = OrbitCamera::home();
        let (u, _) = cam.basis();
        cam.walk(0.0, 1.0, 1.0);

        assert!(cam.pivot.dot(u) > 0.0);
        assert!(cam.pivot.x > 0.0);
    }

    #[test]
    fn tumble_stops_short_of_the_poles() {
        let mut cam = OrbitCamera::home();
        cam.tumble(0.0, 10_000.0);
        assert!(cam.pitch <= 1.5);

        // basis still works from almost straight above
        let (u, v) = cam.basis();
        assert!((u.length() - 1.0).abs() < 1e-4);
        assert!((v.length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn set_eye_gives_back_the_eye_it_was_given() {
        let mut cam = OrbitCamera::home();
        cam.pivot = vec3(1.0, 0.5, -2.0);
        let eye = vec3(-4.0, 6.0, 3.0);
        cam.set_eye(eye);

        assert_vec3_eq(cam.eye(), eye);
        assert_vec3_eq(cam.pivot, vec3(1.0, 0.5, -2.0));
    }

    #[test]
    fn set_eye_undoes_a_tumble_and_a_dolly() {
        let mut moved = OrbitCamera::home();
        moved.tumble(120.0, -40.0);
        moved.dolly(2.0);

        let mut cam = OrbitCamera::home();
        cam.set_eye(moved.eye());
        assert!((cam.yaw - moved.yaw).abs() < 1e-4);
        assert!((cam.pitch - moved.pitch).abs() < 1e-4);
        assert!((cam.dist - moved.dist).abs() < 1e-4);
    }

    #[test]
    fn set_eye_keeps_the_mouse_limits() {
        // straight above and far away
        let mut cam = OrbitCamera::home();
        cam.set_eye(vec3(0.0, 500.0, 0.0));
        assert_eq!(cam.pitch, 1.5);
        assert_eq!(cam.dist, 60.0);

        // eye on the pivot changes nothing
        let mut cam = OrbitCamera::home();
        cam.set_eye(cam.pivot);
        assert_vec3_eq(cam.eye(), OrbitCamera::home().eye());
    }
}
