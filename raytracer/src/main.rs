// the files are split up by what they're for. the mod lines for the stage files (ray, camera, ...
// texture) are in src/raytracer/mod.rs
mod raytracer; // the ray tracer itself, stages 1-4 + soft shadows, depth of field, glossy reflection
mod network;   // render servers and the render farm that shares an image out between them
#[cfg(feature = "viewer")]
mod viewer;    // macroquad preview window: move the camera and objects, then ask for the full render
mod scenes;    // INVLD images 7-11 and the benchmark scene
mod cli;       // server / probe / render / view on the command line
mod job;       // what a render server runs: one job file in, its pixels out

use std::path::Path;

use glam::Vec3;

use raytracer::camera::Camera;
use raytracer::light::Light;
use raytracer::material::Material;
use raytracer::obj::load_obj;
use raytracer::plane::Plane;
use raytracer::polymesh::Polymesh;
use raytracer::render;
use raytracer::scene::Scene;
use raytracer::shape::Shape; // needed for transform_mut on the meshes
use raytracer::sphere::Sphere;
use raytracer::texture::Texture;
use raytracer::{threads, trace}; // images 7-10 below, on every core

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 768;

// diffuse colors (k_d), where each value in vec is the amount of red, green and blue, all from 0 to 1
const RED: Vec3 = Vec3::new(0.8, 0.1, 0.1);
const GREEN: Vec3 = Vec3::new(0.15, 0.6, 0.2);
const BLUE: Vec3 = Vec3::new(0.15, 0.35, 0.9);
const YELLOW: Vec3 = Vec3::new(0.85, 0.65, 0.1);
const WHITE: Vec3 = Vec3::new(0.8, 0.8, 0.8);
const GROUND: Vec3 = Vec3::new(0.5, 0.5, 0.5);

// specular color (k_s) of the shiny spheres
const SPECULAR: Vec3 = Vec3::new(0.7, 0.7, 0.7);


// light intensity
const STRONG_I: Vec3 = Vec3::new(0.8, 0.8, 0.8);
const LOW_I: Vec3 = Vec3::new(0.4, 0.4, 0.4);

/*
Pircutre Requirements: 
* First 3 images:
    * 4 spheres per image on a ground plane with different shading and light conditions
    * 2 lights
    * Demonstrate Blinn-Phong and lambert shading
* Last (4th) image:
    * 4 spheres of the same color, different shininess
*/ 

fn main() {
    // "cargo run --release -- server / probe / render / view" goes to cli.rs. with no arguments the
    // images are rendered right here, one after another
    if cli::run() {
        return;
    }

    let aspect = WIDTH as f32 / HEIGHT as f32;

    // ---------------- image 1: lambert ----------------

    // file this image is saved to
    let path = "image1-lambert.png";

    // start from an empty scene
    let mut scene = Scene::new();

    // creating a ground plane at -1.0 y (radius of spheres is 1, so it's easier to account for it once in plane)
    scene.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, Material { k_d: GROUND, k_s: Vec3::ZERO, p: 1.0 }));

    // four spheres, at 0.0 yz with different colors 
    // k_s is zero on all four, which is what makes them lambert
    scene.add(Sphere::new(Vec3::new(-4.5, 0.0, 0.0), 1.0, Material { k_d: RED, k_s: Vec3::ZERO, p: 1.0 }));
    scene.add(Sphere::new(Vec3::new(-1.5, 0.0, 0.0), 1.0, Material { k_d: GREEN, k_s: Vec3::ZERO, p: 1.0 }));
    scene.add(Sphere::new(Vec3::new(1.5, 0.0, 0.0), 1.0, Material { k_d: BLUE, k_s: Vec3::ZERO, p: 1.0 }));
    scene.add(Sphere::new(Vec3::new(4.5, 0.0, 0.0), 1.0, Material { k_d: YELLOW, k_s: Vec3::ZERO, p: 1.0 }));

    // two white lights, first - stronger intensity, second - lower
    scene.add_light(Light { pos: Vec3::new(-5.0, 10.0, 7.0), i: STRONG_I });
    scene.add_light(Light { pos: Vec3::new(10.0, 7.0, 5.0), i: LOW_I });

    // Default vfov_deg of 45.0
    // camera position chosen arbitrarily, adjusted by AI
    let camera = Camera::new(Vec3::new(0.0, 6.5, 10.5), Vec3::new(0.0, -0.5, -2.0), Vec3::Y, 45.0, aspect);


    let film = render::render(&camera, &scene, WIDTH, HEIGHT);
    film.save(path).expect("failed to save image");
    println!("wrote {path}");

    // ---------------- image 2: blinn-phong ----------------

    let path2 = "image2-blinn-phong.png";
    let mut scene2 = Scene::new();
    scene2.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, Material { k_d: GROUND, k_s: Vec3::ZERO, p: 1.0 }));

    // k_s is now SPECULAR, so it is now considered AKA no longer only diffuse term. Additionally, Phong exponenet is set to 100 or mildly shiny
    scene2.add(Sphere::new(Vec3::new(-4.5, 0.0, 0.0), 1.0, Material { k_d: RED, k_s: SPECULAR, p: 100.0 }));
    scene2.add(Sphere::new(Vec3::new(-1.5, 0.0, 0.0), 1.0, Material { k_d: GREEN, k_s: SPECULAR, p: 100.0 }));
    scene2.add(Sphere::new(Vec3::new(1.5, 0.0, 0.0), 1.0, Material { k_d: BLUE, k_s: SPECULAR, p: 100.0 }));
    scene2.add(Sphere::new(Vec3::new(4.5, 0.0, 0.0), 1.0, Material { k_d: YELLOW, k_s: SPECULAR, p: 100.0 }));

    scene2.add_light(Light { pos: Vec3::new(-5.0, 10.0, 7.0), i: STRONG_I });
    scene2.add_light(Light { pos: Vec3::new(10.0, 7.0, 5.0), i: LOW_I });

    // same camera position
    let camera = Camera::new(Vec3::new(0.0, 6.5, 10.5), Vec3::new(0.0, -0.5, -2.0), Vec3::Y, 45.0, aspect);

    let film = render::render(&camera, &scene2, WIDTH, HEIGHT);
    film.save(path2).expect("failed to save image");
    println!("wrote {path2}");

    // ---------------- image 3: colored lights ----------------

    let path3 = "image3-colored-lights.png";
    let mut scene3 = Scene::new();
    scene3.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, Material { k_d: GROUND, k_s: Vec3::ZERO, p: 1.0 }));

    // Spheres are positioned in a square, their highlight values are different 
    // Spheres with non-zero k_s are diagonal from each other  
    scene3.add(Sphere::new(Vec3::new(-1.8, 0.0, -1.8), 1.0, Material { k_d: WHITE, k_s: Vec3::ZERO, p: 1.0 }));
    scene3.add(Sphere::new(Vec3::new(1.8, 0.0, -1.8), 1.0, Material { k_d: RED, k_s: SPECULAR, p: 50.0 }));
    scene3.add(Sphere::new(Vec3::new(-1.8, 0.0, 1.8), 1.0, Material { k_d: BLUE, k_s: SPECULAR, p: 200.0 }));
    scene3.add(Sphere::new(Vec3::new(1.8, 0.0, 1.8), 1.0, Material { k_d: GREEN, k_s: Vec3::ZERO, p: 1.0 }));

    // Different intesity values are used
    // A warm (orange) light on the right and a cool (blue) light on the left, both at the same height
    scene3.add_light(Light { pos: Vec3::new(9.0, 7.0, 4.0), i: Vec3::new(1.0, 0.65, 0.3) });
    scene3.add_light(Light { pos: Vec3::new(-9.0, 7.0, 4.0), i: Vec3::new(0.3, 0.55, 1.0) });

    // camera position and target are updated
    let camera = Camera::new(Vec3::new(3.0, 7.0, 10.0), Vec3::new(0.0, -0.6, 0.0), Vec3::Y, 45.0, aspect);

    let film = render::render(&camera, &scene3, WIDTH, HEIGHT);
    film.save(path3).expect("failed to save image");
    println!("wrote {path3}");

    // ---------------- image 4: shininess ----------------

    let path4 = "image4-shininess.png";
    let mut scene4 = Scene::new();
    scene4.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, Material { k_d: GROUND, k_s: Vec3::ZERO, p: 1.0 }));

    // A row of spheres. Same color on every sphere, with different p value
    scene4.add(Sphere::new(Vec3::new(-4.5, 0.0, 0.0), 1.0, Material { k_d: BLUE, k_s: SPECULAR, p: 10.0 }));
    scene4.add(Sphere::new(Vec3::new(-1.5, 0.0, 0.0), 1.0, Material { k_d: BLUE, k_s: SPECULAR, p: 100.0 }));
    scene4.add(Sphere::new(Vec3::new(1.5, 0.0, 0.0), 1.0, Material { k_d: BLUE, k_s: SPECULAR, p: 1000.0 }));
    scene4.add(Sphere::new(Vec3::new(4.5, 0.0, 0.0), 1.0, Material { k_d: BLUE, k_s: SPECULAR, p: 10000.0 }));
    
    scene4.add_light(Light { pos: Vec3::new(-5.0, 10.0, 7.0), i: STRONG_I });
    scene4.add_light(Light { pos: Vec3::new(10.0, 7.0, 5.0), i: LOW_I });


    let camera = Camera::new(Vec3::new(0.0, 6.5, 10.5), Vec3::new(0.0, -0.5, -2.0), Vec3::Y, 45.0, aspect);

    let film = render::render(&camera, &scene4, WIDTH, HEIGHT);
    film.save(path4).expect("failed to save image");
    println!("wrote {path4}");

    // ---------------- image 5: Earth ----------------

    let path5 = "image5-earth.png";
    let mut scene5 = Scene::new();
    scene5.add(Plane::new(Vec3::new(0.0, -1.0, 0.0), Vec3::Y, Material { k_d: GROUND, k_s: Vec3::ZERO, p: 1.0 }));

    // k_d of 1 so the texel is the diffuse color as is
    let mut earth = Sphere::new(Vec3::new(0.0, 1.0, 0.0), 2.0, Material { k_d: Vec3::ONE, k_s: Vec3::splat(0.2), p: 50.0 });
    earth.set_texture(Texture::load("textures/earth-map.jpg"));
    earth.transform_mut().set_rotation(Vec3::new(0.0, 90f32.to_radians(), -23.4f32.to_radians())); // africa toward the camera, axis tilted like the real one
    scene5.add(earth);

    scene5.add_light(Light { pos: Vec3::new(-5.0, 10.0, 7.0), i: STRONG_I });
    scene5.add_light(Light { pos: Vec3::new(10.0, 7.0, 5.0), i: LOW_I });

    let camera = Camera::new(Vec3::new(0.0, 3.0, 10.0), Vec3::new(0.0, 0.8, 0.0), Vec3::Y, 45.0, aspect);

    let film = render::render(&camera, &scene5, WIDTH, HEIGHT);
    film.save(path5).expect("failed to save image");
    println!("wrote {path5}");

    // ---------------- image 6: Earth in a starfield ----------------

    let path6 = "image6-starfield.png";
    let mut scene6 = Scene::new();
    scene6.set_background(Vec3::ZERO); // black space instead of BG_COLOR

    let mut earth = Sphere::new(Vec3::new(-1.5, 0.0, 0.0), 3.0, Material { k_d: Vec3::ONE, k_s: Vec3::splat(0.05), p: 100.0 });
    earth.set_texture(Texture::load("textures/earth-map.jpg"));
    earth.transform_mut().set_rotation(Vec3::new(10f32.to_radians(), 0f32.to_radians(), 0.0));
    scene6.add(earth);

    // (x, y, size) of each star on a wall at z = -45, radius = 0.05 * size
    let stars = [
        (-23, 22, 3), (-13, 22, 2), (25, 22, 4), (-20, 21, 2), (-2, 21, 4), (4, 21, 3), (13, 21, 2), (21, 21, 3), (-9, 20, 2), (8, 20, 2),
        (16, 20, 3), (-15, 19, 2), (15, 19, 2), (-30, 18, 2), (-27, 18, 2), (-10, 18, 2), (-1, 18, 2), (8, 18, 2), (11, 18, 3), (21, 18, 2),
        (26, 18, 2), (-29, 17, 2), (-4, 17, 2), (6, 17, 2), (15, 17, 2), (-27, 16, 3), (-21, 16, 2), (22, 16, 2), (1, 15, 3), (9, 15, 2),
        (26, 15, 2), (17, 14, 3), (20, 14, 2), (-30, 13, 3), (13, 12, 2), (17, 12, 2), (19, 12, 2), (-25, 11, 2), (14, 10, 2), (26, 10, 3),
        (20, 9, 2), (-28, 7, 2), (22, 7, 4), (26, 6, 2), (15, 5, 3), (20, 5, 2), (14, 4, 2), (16, 4, 2), (18, 4, 3), (29, 4, 2),
        (21, 3, 2), (23, 2, 2), (-30, 1, 3), (-28, 1, 2), (10, 1, 2), (15, 1, 3), (22, 1, 2), (24, -1, 2), (-27, -2, 2), (16, -3, 2),
        (18, -3, 3), (-30, -4, 2), (22, -4, 2), (14, -5, 2), (26, -5, 2), (16, -6, 3), (9, -7, 2), (14, -7, 2), (-28, -8, 3), (20, -9, 3),
        (27, -9, 2), (13, -11, 2), (8, -12, 4), (12, -12, 4), (18, -12, 2), (24, -12, 2), (-28, -13, 3), (27, -13, 2), (10, -14, 3), (18, -14, 2),
        (-30, -15, 2), (11, -15, 3), (-27, -16, 3), (17, -16, 2), (25, -16, 3), (29, -16, 2), (-25, -17, 3), (5, -17, 2), (-30, -18, 3), (1, -18, 2),
        (-27, -19, 2), (5, -19, 2), (15, -19, 2), (-30, -20, 2), (-24, -20, 3), (-14, -20, 2), (2, -20, 3), (9, -20, 3), (17, -20, 2), (29, -20, 2),
        (-26, -21, 4), (-10, -21, 2), (-1, -21, 2), (1, -21, 3), (19, -21, 2), (27, -21, 3), (-20, -22, 3), (-14, -22, 2), (10, -22, 2), (29, -22, 2),
    ];

    // white, blue-ish and yellow-ish stars, k_d close to 1 so the sun makes them bright
    let star_colors = [Vec3::ONE, Vec3::new(0.75, 0.85, 1.0), Vec3::new(1.0, 0.95, 0.75)];
    for (k, (x, y, size)) in stars.into_iter().enumerate() {
        let star = Material { k_d: star_colors[k % 3], k_s: Vec3::ZERO, p: 1.0 };
        scene6.add(Sphere::new(Vec3::new(x as f32, y as f32, -45.0), 0.05 * size as f32, star));
    }

    // one sun, up and to the left in front of the earth, so its right side falls into night
    scene6.add_light(Light { pos: Vec3::new(-30.0, 15.0, 30.0), i: Vec3::ONE });

    let camera = Camera::new(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::Y, 45.0, aspect);

    let film = render::render(&camera, &scene6, WIDTH, HEIGHT);
    film.save(path6).expect("failed to save image");
    println!("wrote {path6}");

    // ---------------- images 7-10: final project (scenes.rs) ----------------

    // soft shadows, glossy reflection, depth of field, then all of it together, n x n samples
    // per pixel on every core of this machine. image 11 (the blender scene) is too slow for one machine
    // without a BVH, it's for the farm: cargo run --release -- render 11 --servers ...
    for number in 7..=10 {
        let (job, path) = scenes::final_scene(number).expect("scenes 7-10 exist");
        let film = trace::render_image(&job, threads::core_count());
        film.save(path).expect("failed to save image");
        println!("wrote {path}");
    }
}
