# CS 116A final project: remote multi-server renderer

A ray tracer with Option D (soft shadows, depth of field, glossy reflection) and a render farm that spreads one image over several render servers. The servers are reached through a hub, and everything travels over WireGuard.

### Poster and Video links on a Google Drive:
https://drive.google.com/drive/folders/1H4O1frOhKcHf8Ve3ryhS3mam5nw0xfmm?usp=sharing

| folder | what it is | runs on |
|---|---|---|
| `raytracer/` | the ray tracer: images 1-11, the render farm, the preview window, and `raytracer job` | the Mac (farm and preview), and every render server (`raytracer job`) |
| `hub/` | a Rocket JSON hub at `10.20.0.1:8000`: your devices, the render servers it knows, their files and jobs | the DigitalOcean server |
| `server/` | the render server: stores what the hub sends, runs `raytracer job`, hands the output back | each render server, at `10.21.0.x:7878` |
| `poster/` | the final project poster, in PowerPoint and PDF | |

## Build and run

All it needs is Rust (stable, from rustup). From a clean clone:

```sh
cd final-project/raytracer
cargo build --release
cargo run --release                 # images 1-10 into raytracer/, about 10 s on an M1
cargo run --release -- render 11    # image 11 on this machine alone, about 7 minutes on an M1
cargo run --release -- demo         # the Option D demo: one scene with each effect off and on, then the noise strip
cargo run --release -- view 10      # the preview window: move the camera, objects, aperture and focus, Enter renders
```

The hub and the render server build the same way, with `cargo build --release` in `hub/` and in `server/`. On Linux the preview window needs macroquad's system libraries (X11, OpenGL and ALSA headers); `cargo build --release --no-default-features` leaves the window out.

## Images

The renders are in `raytracer/`, where the program writes them: PNG at full resolution, 1024 x 768 (images 11 and 12 are 1280 x 720). Images 1 to 6 are stage 4's, byte for byte.

| | files | what it shows |
|---|---|---|
| hero | `image10-final.png` | everything together: soft shadows, a glossy floor, a mirror ball and depth of field, focused on the earth (n = 6) |
| before and after, same camera | `image2-blinn-phong.png`, `image7-soft-shadows.png` | stage 4's renderer (one ray per pixel, two point lights), then the final one (the same two lights as square area lights, n = 5) |
| before and after, same camera | `image4-shininess.png`, `image8-glossy.png` | stage 4's row of spheres, then the same row as mirrors with glossy blur a = 0, 0.15, 0.35 and 0.65 (n = 8) |
| artifact and fix | `image2-blinn-phong.png`, `image7-soft-shadows.png` | aliasing: one ray through each pixel's center leaves jagged edges in image 2; 5 x 5 jittered samples a pixel smooth them in image 7 |
| artifact and fix | `demo7-noise-strip.png` | noise: an area light's shadow at n = 1, 2, 4, 8 and 16. At n = 1 every sample aims at the light's middle, so the shadow is hard; at n = 2 it's grainy, and more samples average the grain away |
| more | `image9-depth-of-field.png`, `image11-table.png`, `image12-showcase.png` | depth of field focused on the green ball; stage 3's vase and table (about 6,900 triangles), the farm's scene; every effect at once, dozens of matte, glossy and mirror balls under four area lights (n = 16) |

`cargo run --release -- demo` writes the noise strip and six renders of one scene: everything off (`demo1-all-off.png`, the stage 4 renderer), anti-aliasing alone, then soft shadows, depth of field and glossy reflection each added to it, then everything on (`demo6-all-on.png`).

## How a render goes

1. `raytracer render N --hub 10.20.0.1:8000` on the Mac asks the hub for its render servers and starts a relay for each one.
2. The farm sends each server a sample task, uploads the scene once as a file, then hands out tasks sized to each server's speed. The hub passes that one upload on to every render server. A server that has an earlier scene gets only a patch of it, so a moved object costs about 100 bytes.
3. The hub passes each task on as a job. The render server runs `raytracer job` on it and keeps the output: the task's pixels sorted by position and deflated, usually 2 to 8 times smaller than 3 bytes a pixel.
4. The relay reads the output back through the hub and checks its checksum. The farm puts the image together.

If the hub can't be reached, or none of its render servers answers, `render` and `view` say so and ask whether to render on the Mac alone.

## Try it on one machine

```sh
cd server && scripts/try-local.sh --raytracer 7   # the hub, a render server and scene 7 through them, all on 127.0.0.1
```

## Full setup process

1. The hub, on a fresh Ubuntu or Debian server:
   ```sh
   cd hub
   CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build --release --target x86_64-unknown-linux-musl
   scp deploy/setup-server.sh deploy/hub-link.sh deploy/hub.service root@SERVER:/root/hub-deploy/
   ssh root@SERVER sh /root/hub-deploy/setup-server.sh
   ```
   That sets up `wg0`, the firewall and the `hub` service. Then copy the binary to `/usr/local/bin/hub` and `Rocket.toml` to `/etc/hub/Rocket.toml`, add a `[Peer]` for each of your devices to `/etc/wireguard/wg0.conf`, apply it with `wg syncconf wg0 <(wg-quick strip wg0)`, and run `systemctl restart hub`.
2. Each render server: `hub/scripts/connect-server.sh root@SERVER --name render-1` links it over WireGuard. Then `server/scripts/deploy-server.sh root@SERVER --name render-1` installs the render server and the ray tracer.
3. From the Mac: `cd raytracer && cargo run --release -- render 11 --hub 10.20.0.1:8000`.

## Tests

```sh
(cd raytracer && cargo test --release)
(cd hub && cargo test)
(cd server && cargo test)
```

`server` needs `hub` next to it, since it reads the hub's packet files.

## Video

Located in the Google Drive. Use link at the top of the README file. 

## Credits

- `raytracer/textures/earth-map.jpg`, the earth in images 5, 6 and 10: from course project files.
- `raytracer/models/suzanne.obj`: Suzanne, Blender's built-in test mesh (Blender Foundation). Only the tests load it.
- `raytracer/models/vase.obj`, `table.obj` and `backdrop.obj`: the stage 3 Blender scene, exported to .obj.
- The poster is made from the course's poster template, by Professor Kevin Smith.
- Rust crates, listed in each folder's `Cargo.toml`: glam, image, macroquad, serde, serde_json, reqwest and flate2 in the ray tracer, and Rocket in the hub and the render server.
- The math follows the CS 116A lecture slides and Marschner and Shirley's *Fundamentals of Computer Graphics*, section 13.4. The poster's Key References list the papers.
