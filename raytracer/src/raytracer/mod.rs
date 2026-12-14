// the ray tracer itself: the stage 1-4 files plus the final project's
// distribution ray tracing (trace.rs, sampler.rs)

pub mod ray;
pub mod camera;
pub mod film;
pub mod light;
pub mod material;
pub mod shape;
pub mod sphere;
pub mod plane;
pub mod scene;
pub mod render;
pub mod polymesh; // triangle mesh (stage 3)
pub mod obj;      // .obj reader (stage 3)
pub mod texture;  // texture map (stage 4)
pub mod sampler;  // random samples (M&S 13.4)
pub mod trace;    // soft shadows, depth of field, glossy reflection
pub mod threads;  // render threads (stage 2)
