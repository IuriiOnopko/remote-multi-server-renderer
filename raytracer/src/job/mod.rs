// the render server's side of the ray tracer: a job file in, the pixels and the progress out

pub mod spec;     // the job file: which scene file and camera, how big, which pixels
pub mod progress; // "done total" into the progress file while it renders
pub mod run;      // raytracer job <data> <output> [progress], start to finish
