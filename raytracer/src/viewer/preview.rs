use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::Vec3;
// imported by name, macroquad's prelude has its own Vec3, Camera and Mesh
use macroquad::prelude::{
  Camera3D, Color, Conf, DrawTextureParams, FilterMode, KeyCode, Mesh, MouseButton, Texture2D, Vec2, Vertex, WHITE,
  clear_background, draw_cube, draw_line_3d, draw_mesh, draw_rectangle, draw_text, draw_texture_ex, get_frame_time,
  is_key_down, is_key_pressed, is_mouse_button_down, is_mouse_button_pressed, is_mouse_button_released, mouse_position,
  mouse_wheel, next_frame, screen_height, screen_width, set_camera, set_default_camera, vec2,
};

use crate::network::farm::{Event, Farm, ServerInfo, State};
use crate::raytracer::camera::Camera;
use crate::raytracer::film::Film;
use crate::raytracer::render::EPS;
use crate::raytracer::scene::Scene;
use crate::raytracer::shape::Shape;
use crate::raytracer::trace::Job;
use crate::scenes;
use crate::viewer::orbit::OrbitCamera;

// the scene is drawn as flat shaded triangles (Shape::preview), which macroquad redraws every frame, so
// the camera and the objects move in real time. Enter sends the scene to the render farm. Afterwards, 
// the ray traced pixels come back in random order and cover the preview as they arrive. This
// allows the user to see progress in real time, seeing that program has not stalled.

const MOVE_SPEED: f32 = 2.0; // units per second for the arrows and J / K (stage 2's viewer)
const CLICK_SLOP: f32 = 4.0; // pixels the mouse can move before a click turns into a drag
const PROBE_EVERY: Duration = Duration::from_secs(30); // sample tasks while idle, "at regular periods"
const SAVE_FILE: &str = "image-view.png";
const HIGHLIGHT: Vec3 = Vec3::new(1.0, 0.65, 0.0); // selected object
const PIECE: usize = 4800; // indices per macroquad draw call, it takes under 5000

pub fn open(number: u32, farm: Farm) {
  let Some((job, _)) = scenes::final_scene(number) else {
    eprintln!("there is no final scene {number}, they are 7-11");
    return;
  };
  let conf = Conf {
    window_title: format!("CS116A final project - scene {number}"),
    window_width: job.width as i32,
    window_height: job.height as i32,
    window_resizable: false, // the window has the render's shape
    ..Default::default()
  };
  macroquad::Window::from_config(conf, run(job, farm));
}

// macroquad has its own (older) glam, so vectors cross over by their numbers
fn mq(v: Vec3) -> macroquad::math::Vec3 {
  macroquad::math::vec3(v.x, v.y, v.z)
}

fn to_color(c: Vec3) -> Color {
  Color::new(c.x.clamp(0.0, 1.0), c.y.clamp(0.0, 1.0), c.z.clamp(0.0, 1.0), 1.0)
}

// mouse position (y down) -> s,t for Camera::ray (t = 0 at the bottom), from stage 2's viewer
fn window_to_st(mx: f32, my: f32, win_w: f32, win_h: f32) -> (f32, f32) {
  (mx / win_w, 1.0 - my / win_h)
}

// arrows move along x and z, J / K along y, opposite keys cancel out (stage 2's viewer)
fn object_step(left: bool, right: bool, up: bool, down: bool, j: bool, k: bool) -> Vec3 {
  let axis = |minus: bool, plus: bool| plus as i32 as f32 - minus as i32 as f32;
  Vec3::new(axis(left, right), axis(j, k), axis(up, down))
}

// what the camera looks at in the middle of the view, for the orbit camera to turn around
fn view_center(camera: &Camera, scene: &Scene) -> Vec3 {
  let ray = camera.ray(0.5, 0.5);
  match scene.nearest_hit(&ray, EPS, f32::INFINITY) {
    Some(hit) => hit.p,
    None => camera.eye() + camera.forward() * 10.0,
  }
}

fn orbit_around(eye: Vec3, pivot: Vec3) -> OrbitCamera {
  let mut cam = OrbitCamera::home();
  cam.pivot = pivot;
  cam.set_eye(eye);
  cam
}

// direction the preview is lit from: toward the first light, or from above and in front
fn light_direction(scene: &Scene) -> Vec3 {
  let from = scene.lights().first().map(|l| l.pos).or(scene.area_lights().first().map(|l| l.point(glam::Vec2::splat(0.5))));
  from.unwrap_or(Vec3::new(4.0, 8.0, 6.0)).normalize_or(Vec3::Y)
}

// a shape's preview triangles moved into the world and flat shaded from `light`, in pieces small enough
// for one draw call
fn shape_meshes(shape: &dyn Shape, light: Vec3, selected: bool) -> Vec<Mesh> {
  let to_world = shape.transform().local_to_world();
  let silver = shape.mirror().k_m.max_element() * 0.5; // mirrors look a bit silver
  let mut meshes = Vec::new();
  let (mut vertices, mut indices) = (Vec::new(), Vec::new());
  for tri in shape.preview() {
    let p = tri.map(|v| to_world.transform_point3(v));
    let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
    let k_d = shape.k_d((tri[0] + tri[1] + tri[2]) / 3.0); // the texel, on the earth
    // both sides lit the same, the preview doesn't know which way a triangle faces
    let mut c = k_d.lerp(Vec3::splat(0.85), silver) * (0.35 + 0.65 * n.dot(light).abs());
    if selected {
      c = c.lerp(HIGHLIGHT, 0.35);
    }
    for v in p {
      indices.push(vertices.len() as u16);
      vertices.push(Vertex::new2(mq(v), vec2(0.0, 0.0), to_color(c)));
    }
    if indices.len() >= PIECE {
      meshes.push(Mesh { vertices: std::mem::take(&mut vertices), indices: std::mem::take(&mut indices), texture: None });
    }
  }
  if !indices.is_empty() {
    meshes.push(Mesh { vertices, indices, texture: None });
  }
  meshes
}

fn all_meshes(scene: &Scene, light: Vec3, selected: Option<usize>) -> Vec<Vec<Mesh>> {
  scene.shapes().iter().enumerate().map(|(i, s)| shape_meshes(s.as_ref(), light, selected == Some(i))).collect()
}

fn draw_lights(scene: &Scene) {
  let yellow = Color::new(1.0, 0.85, 0.25, 1.0);
  for light in scene.lights() {
    draw_cube(mq(light.pos), macroquad::math::vec3(0.25, 0.25, 0.25), None, yellow);
  }
  // area lights: the parallelogram and its diagonals
  for light in scene.area_lights() {
    let corners = [light.c, light.c + light.a, light.c + light.a + light.b, light.c + light.b];
    for k in 0..4 {
      draw_line_3d(mq(corners[k]), mq(corners[(k + 1) % 4]), yellow);
    }
    draw_line_3d(mq(corners[0]), mq(corners[2]), yellow);
    draw_line_3d(mq(corners[1]), mq(corners[3]), yellow);
  }
}

// a ring where the plane of focus crosses the middle of the view
fn draw_focus(eye: Vec3, forward: Vec3, focus: f32) {
  let center = eye + forward * focus;
  let u = forward.cross(Vec3::Y).normalize_or(Vec3::X);
  let v = u.cross(forward);
  let r = 0.05 * focus;
  let point = |k: u32| {
    let angle = k as f32 / 32.0 * std::f32::consts::TAU;
    center + r * (angle.cos() * u + angle.sin() * v)
  };
  for k in 0..32 {
    draw_line_3d(mq(point(k)), mq(point(k + 1)), Color::new(0.35, 0.95, 0.95, 1.0));
  }
}

fn key_axis(minus: KeyCode, plus: KeyCode) -> f32 {
  is_key_down(plus) as i32 as f32 - is_key_down(minus) as i32 as f32
}

// the render as it is now (pixels not back yet are black) -> SAVE_FILE
fn save_render(rgba: &[u8], w: u32, h: u32) -> String {
  let mut film = Film::new(w, h);
  for (k, px) in rgba.chunks(4).enumerate() {
    let (x, row) = (k as u32 % w, k as u32 / w);
    film.set_pixel(x, h - 1 - row, (px[0], px[1], px[2])); // texture rows start at the top
  }
  match film.save(SAVE_FILE) {
    Ok(()) => format!("saved {SAVE_FILE}"),
    Err(e) => format!("couldn't save {SAVE_FILE}: {e}"),
  }
}

struct Hud<'a> {
  lens: String,
  status: &'a str,
  servers: &'a [ServerInfo],
  progress: Option<(f32, f32)>, // (fraction done, seconds so far) while rendering
}

fn draw_hud(hud: &Hud) {
  let dim = Color::new(0.0, 0.0, 0.0, 0.6);
  let white = Color::new(0.92, 0.93, 0.96, 1.0);
  let grey = Color::new(0.7, 0.7, 0.7, 1.0);

  draw_rectangle(0.0, 0.0, screen_width(), 96.0, dim);
  draw_text("drag: turn   right drag: pan   wheel: zoom   WASD: walk   R: reset   click: select   arrows, J/K: move   Esc: deselect", 10.0, 20.0, 18.0, white);
  draw_text(&hud.lens, 10.0, 42.0, 18.0, white);
  draw_text("Enter: render on the farm   Backspace: stop   Tab: show / hide the render   P: probe the servers   I: save", 10.0, 64.0, 18.0, white);
  draw_text(hud.status, 10.0, 86.0, 18.0, Color::new(1.0, 0.75, 0.3, 1.0));

  // the servers, bottom left
  let rows = hud.servers.len() as f32 + 1.0;
  let top = screen_height() - 26.0 - rows * 20.0;
  draw_rectangle(0.0, top - 18.0, 830.0, rows * 20.0 + 26.0, dim);
  draw_text("server                 state       thr   rays/s    ping   job px/s   pixels  tasks  queued  dropped", 10.0, top, 18.0, grey);
  for (k, s) in hud.servers.iter().enumerate() {
    let state = match &s.state {
      State::Connecting => "connecting".to_string(),
      State::Ready => "ready".to_string(),
      State::Down(_) => "down".to_string(),
    };
    let (rays, ping) = match s.probe {
      Some(p) => (format!("{:.0}k", p.samples_per_sec / 1000.0), format!("{:.1}ms", p.ping_ms)),
      None => ("-".to_string(), "-".to_string()),
    };
    let line = format!(
      "{:<22} {:<11} {:>3} {:>8} {:>7} {:>10.0} {:>8} {:>6} {:>7} {:>8}",
      s.name, state, s.threads, rays, ping, s.speed, s.pixels, s.tasks, s.queued, s.dropped
    );
    draw_text(&line, 10.0, top + 20.0 * (k as f32 + 1.0), 18.0, white);
  }

  // progress bar along the bottom
  if let Some((done, secs)) = hud.progress {
    draw_rectangle(0.0, screen_height() - 8.0, screen_width() * done, 8.0, Color::new(0.35, 0.95, 0.95, 1.0));
    draw_text(&format!("{:.0}%  {secs:.1} s", done * 100.0), screen_width() - 130.0, screen_height() - 14.0, 18.0, white);
  }
}

async fn run(mut job: Job, mut farm: Farm) {
  let (w, h) = (job.width, job.height);
  let aspect = w as f32 / h as f32;
  let original = job.camera.clone(); // the scene's own camera, used as it is until the view moves
  let light = light_direction(&job.scene);

  let home_pivot = view_center(&original, &job.scene);
  let mut cam = orbit_around(original.eye(), home_pivot);
  let mut moved = false;
  let vfov = original.vfov();
  let (mut aperture, mut focus) = original.lens();
  if aperture == 0.0 {
    focus = (home_pivot - original.eye()).length();
  }
  let mut n = job.n;

  let mut selected: Option<usize> = None;
  let mut meshes = all_meshes(&job.scene, light, selected);

  // the ray traced image, alpha 0 where no pixel has come back yet
  let mut rgba = vec![0u8; (w * h * 4) as usize];
  let texture = Texture2D::from_rgba8(w as u16, h as u16, &rgba);
  texture.set_filter(FilterMode::Nearest);
  let mut stale = false;
  let mut show_render = true;
  let mut last_view = (original.eye(), original.forward(), aperture, focus); // eye, direction and lens last frame
  let mut render: Option<u32> = None; // id of the render in progress
  let mut got = 0u64;
  let mut started = Instant::now();
  let mut servers: Vec<ServerInfo> = Vec::new();
  let mut status = String::from("ready");
  farm.probe();
  let mut last_probe = Instant::now();

  let mut last_mouse = Vec2::from(mouse_position());
  let mut press_at = last_mouse;
  let mut dragging = false;

  loop {
    let dt = get_frame_time();

    // --- camera, same input as stage 2's viewer ---
    let mouse = Vec2::from(mouse_position());
    if is_mouse_button_pressed(MouseButton::Left) {
      press_at = mouse;
      dragging = false;
    }
    if is_mouse_button_down(MouseButton::Left) && mouse.distance(press_at) > CLICK_SLOP {
      dragging = true;
    }
    let delta = mouse - last_mouse;
    last_mouse = mouse;

    let before = (cam.pivot, cam.yaw, cam.pitch, cam.dist);
    if is_mouse_button_down(MouseButton::Left) && dragging {
      cam.tumble(delta.x, delta.y);
    }
    if is_mouse_button_down(MouseButton::Right) {
      cam.pan(delta.x, delta.y);
    }
    let (_, wheel) = mouse_wheel();
    if wheel != 0.0 {
      cam.dolly(wheel);
    }
    let (forward, right) = (key_axis(KeyCode::S, KeyCode::W), key_axis(KeyCode::A, KeyCode::D));
    if forward != 0.0 || right != 0.0 {
      cam.walk(forward, right, dt);
    }
    if (cam.pivot, cam.yaw, cam.pitch, cam.dist) != before {
      moved = true;
    }
    if is_key_pressed(KeyCode::R) {
      cam = orbit_around(original.eye(), home_pivot);
      moved = false;
    }

    // --- lens and samples ---
    if is_key_pressed(KeyCode::RightBracket) {
      aperture += 0.05;
    }
    if is_key_pressed(KeyCode::LeftBracket) {
      aperture = (aperture - 0.05).max(0.0);
    }
    if is_key_pressed(KeyCode::Equal) {
      focus += 0.5;
    }
    if is_key_pressed(KeyCode::Minus) {
      focus = (focus - 0.5).max(0.5);
    }
    if is_key_pressed(KeyCode::M) {
      n = (n + 1).min(8);
    }
    if is_key_pressed(KeyCode::N) {
      n = n.saturating_sub(1).max(1);
    }

    // the camera Enter would render with
    let mut camera = if moved { Camera::new(cam.eye(), cam.pivot, Vec3::Y, vfov, aspect) } else { original.clone() };
    camera.set_lens(aperture, focus);

    if is_key_pressed(KeyCode::F) {
      // focus on the selected object, or on what the view turns around
      let at = selected.map(|i| job.scene.shapes()[i].transform().translate()).unwrap_or(cam.pivot);
      focus = (at - camera.eye()).dot(camera.forward()).max(0.5);
    }

    // --- selection: one ray through the clicked pixel ---
    if is_mouse_button_released(MouseButton::Left) && !dragging {
      let (s, t) = window_to_st(mouse.x, mouse.y, screen_width(), screen_height());
      let picked = job.scene.nearest_shape(&camera.ray(s, t), EPS);
      if picked != selected {
        let old = selected;
        selected = picked;
        for i in [old, picked].into_iter().flatten() {
          meshes[i] = shape_meshes(job.scene.shapes()[i].as_ref(), light, selected == Some(i));
        }
      }
    }
    if is_key_pressed(KeyCode::Escape) {
      if let Some(i) = selected.take() {
        meshes[i] = shape_meshes(job.scene.shapes()[i].as_ref(), light, false);
      }
    }

    // --- moving the selected object ---
    let step = object_step(
      is_key_down(KeyCode::Left), is_key_down(KeyCode::Right),
      is_key_down(KeyCode::Up), is_key_down(KeyCode::Down),
      is_key_down(KeyCode::J), is_key_down(KeyCode::K),
    );
    if let (Some(i), true) = (selected, step != Vec3::ZERO) {
      let shape = job.scene.shape_mut(i);
      let at = shape.transform().translate();
      shape.transform_mut().set_translate(at + step * MOVE_SPEED * dt);
      meshes[i] = shape_meshes(job.scene.shapes()[i].as_ref(), light, true);
    }

    // a render of another view is hidden the moment the camera, the lens or an object changes, so
    // the preview shows what Enter would send now. Tab brings the last render back
    let view = (camera.eye(), camera.forward(), aperture, focus);
    if (view != last_view || (selected.is_some() && step != Vec3::ZERO)) && show_render && got > 0 {
      show_render = false;
      status = String::from("the view changed: Enter renders it, Tab shows the last render");
    }
    last_view = view;

    // --- the render farm ---
    if is_key_pressed(KeyCode::Enter) {
      // the scene as it is now; the farm only sends it to servers that don't have these bytes yet
      let id = farm.render(Arc::new(job.scene.encode()), camera.clone(), w, h, n);
      render = Some(id);
      rgba.fill(0);
      stale = true;
      got = 0;
      started = Instant::now();
      show_render = true;
      status = format!("rendering with {n} x {n} samples per pixel");
    }
    if is_key_pressed(KeyCode::Backspace) && render.is_some() {
      farm.cancel();
    }
    if is_key_pressed(KeyCode::Tab) {
      show_render = !show_render;
    }
    if is_key_pressed(KeyCode::P) || (render.is_none() && last_probe.elapsed() > PROBE_EVERY) {
      farm.probe();
      last_probe = Instant::now();
    }
    if is_key_pressed(KeyCode::I) {
      status = save_render(&rgba, w, h);
    }

    while let Ok(event) = farm.events.try_recv() {
      match event {
        Event::Pixels { job: id, idx, rgb } if Some(id) == render => {
          for (k, &i) in idx.iter().enumerate() {
            let (x, y) = (i % w, i / w);
            let at = 4 * (x + (h - 1 - y) * w) as usize; // film y = 0 is the bottom row
            rgba[at..at + 3].copy_from_slice(&rgb[3 * k..3 * k + 3]);
            rgba[at + 3] = 255;
          }
          got += idx.len() as u64;
          stale = true;
        }
        Event::Done { job: id, secs } if Some(id) == render => {
          render = None;
          status = format!("done in {secs:.1} s   I: save as {SAVE_FILE}   Tab: preview");
        }
        Event::Failed { job: id, reason } if Some(id) == render => {
          render = None;
          status = format!("render stopped: {reason}");
        }
        Event::Servers(infos) => servers = infos,
        // what a server that has the last scene gets instead of the whole one (delta.rs)
        Event::Delta { job: id, patch, .. } if Some(id) == render => status = format!("{status}, the scene as a {patch} byte patch"),
        _ => {}
      }
    }
    if stale {
      texture.update_from_bytes(w, h, &rgba);
      stale = false;
    }

    // --- draw: the preview, then the ray traced pixels on top ---
    clear_background(to_color(job.scene.background()));
    set_camera(&Camera3D {
      position: mq(camera.eye()),
      target: mq(camera.eye() + camera.forward()),
      up: mq(Vec3::Y),
      fovy: vfov.to_radians(),
      aspect: Some(aspect),
      ..Default::default()
    });
    for pieces in &meshes {
      for mesh in pieces {
        draw_mesh(mesh);
      }
    }
    draw_lights(&job.scene);
    if aperture > 0.0 {
      draw_focus(camera.eye(), camera.forward(), focus);
    }
    set_default_camera();

    if show_render {
      draw_texture_ex(&texture, 0.0, 0.0, WHITE, DrawTextureParams {
        dest_size: Some(vec2(screen_width(), screen_height())),
        ..Default::default()
      });
    }

    let selection = match selected {
      Some(i) => {
        let p = job.scene.shapes()[i].transform().translate();
        format!("   selected: object {i} at ({:.2}, {:.2}, {:.2})", p.x, p.y, p.z)
      }
      None => String::new(),
    };
    // where the camera Enter would render with is, once it has left the scene's own
    let eye = camera.eye();
    let camera_note = if moved { format!("   camera at ({:.2}, {:.2}, {:.2}), R: back", eye.x, eye.y, eye.z) } else { String::new() };
    draw_hud(&Hud {
      lens: format!(
        "[ ]: aperture {aperture:.2}   - =: focus {focus:.2}   F: focus on the selection   N M: {n} x {n} samples per pixel"
      ),
      status: &format!("{status}{camera_note}{selection}"),
      servers: &servers,
      progress: render.map(|_| (got as f32 / (w * h) as f32, started.elapsed().as_secs_f32())),
    });

    next_frame().await;
  }
}


// ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
  use super::*;
  use crate::raytracer::material::Material;
  use crate::raytracer::polymesh::Polymesh;
  use crate::raytracer::sphere::Sphere;

  /// Window pixel coordinates (y down) map to the camera's (s, t) (t up): the top-left corner is (0, 1), the
  /// bottom-right (1, 0), and the center (0.5, 0.5).
  #[test]
  fn window_corners_map_to_the_camera_corners() {
    assert_eq!(window_to_st(0.0, 0.0, 1024.0, 768.0), (0.0, 1.0));
    assert_eq!(window_to_st(1024.0, 768.0, 1024.0, 768.0), (1.0, 0.0));
    assert_eq!(window_to_st(512.0, 384.0, 1024.0, 768.0), (0.5, 0.5));
  }

  /// The arrow keys move the selected object along x and z, Up moving it away from the camera along -z, J and K
  /// move it down and up along y, and opposite keys held together cancel out.
  #[test]
  fn keys_map_to_the_requested_axes() {
    assert_eq!(object_step(false, true, false, false, false, false), Vec3::X);
    assert_eq!(object_step(false, false, true, false, false, false), -Vec3::Z); // Away from the camera.
    assert_eq!(object_step(false, false, false, false, false, true), Vec3::Y);  // K moves it up.
    assert_eq!(object_step(true, true, false, false, false, false), Vec3::ZERO);
  }

  /// The orbit camera starts exactly at the scene's own camera and turns around the point in the middle of the
  /// view, so opening the preview doesn't make the view jump.
  #[test]
  fn orbit_starts_at_the_scenes_camera_looking_at_the_middle_of_the_view() {
    let job = scenes::depth_of_field();
    let pivot = view_center(&job.camera, &job.scene);
    let cam = orbit_around(job.camera.eye(), pivot);
    assert!(cam.eye().abs_diff_eq(job.camera.eye(), 1e-3));
    // The pivot is straight ahead of the scene's camera.
    assert!((pivot - job.camera.eye()).normalize().abs_diff_eq(job.camera.forward(), 1e-3));
  }

  /// A big mesh (Suzanne) is split into pieces small enough for one macroquad draw call each, and together the
  /// pieces still hold every triangle.
  #[test]
  fn big_meshes_are_split_into_pieces_one_draw_call_takes() {
    let mesh = crate::raytracer::obj::load_obj("models/suzanne.obj", Material { k_d: Vec3::ONE, k_s: Vec3::ZERO, p: 1.0 });
    let triangles = mesh.triangle_count();
    let pieces = shape_meshes(&mesh, Vec3::Y, false);
    assert!(pieces.len() > 1);
    assert!(pieces.iter().all(|m| m.indices.len() < 5000 && m.vertices.len() < 10000));
    assert_eq!(pieces.iter().map(|m| m.indices.len()).sum::<usize>(), 3 * triangles);
    let _ = Polymesh::pyramid; // Keeps the Polymesh import used; the preview takes any shape.
  }

  /// The preview triangles of a moved sphere lie on that sphere's surface in world space, so the preview draws
  /// each shape where the ray tracer sees it.
  #[test]
  fn preview_is_placed_where_the_shape_is() {
    let sphere = Sphere::new(Vec3::new(5.0, 1.0, -2.0), 0.5, Material { k_d: Vec3::ONE, k_s: Vec3::ZERO, p: 1.0 });
    for mesh in shape_meshes(&sphere, Vec3::Y, false) {
      for v in &mesh.vertices {
        let p = Vec3::new(v.position.x, v.position.y, v.position.z);
        assert!((p.distance(Vec3::new(5.0, 1.0, -2.0)) - 0.5).abs() < 1e-4);
      }
    }
  }
}
