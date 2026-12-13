# Singalong

Low-latency real-time vocal monitor sidecar in Rust.

Hear yourself sing in your headphones over Spotify, Apple Music, YouTube, or any other audio playing on your computer — without setting up virtual audio cables, OBS, or a full DAW.

## How it works

Your OS mixer already blends sound from multiple apps into your headphones. Singalong captures your microphone, runs a zero-allocation Rust vocal chain, and sends your processed voice straight to your headphones alongside whatever music is playing.

### Vocal chain (`singalong-core`)
- **High-pass filter (85 Hz)** to clear desk rumble and plosives
- **Smooth noise gate** with hysteresis and hold so quiet rooms stay clean without cutting off phrase endings
- **Soft-knee vocal compressor** to level quiet verses and belted choruses
- **Vocal presence & air EQ** for clarity over a music mix
- **True stereo vocal reverb** with pre-delay and mud-trimming send high-pass
- **Safety limiter** to prevent harsh digital clipping or feedback spikes
- **Drift-resilient clock bridge** so USB microphones and wireless headsets stay tightly synced even when their hardware sample rates or clocks differ

## Presets
- **Studio Booth** — tight, upfront condenser sound
- **A Cappella** — warm live room tuned for vocal harmonies
- **Concert Hall** — wide stage reverb tail
- **Raw Direct** — dry, uncolored low-latency monitoring

## Running from source

Requires Rust (`cargo`). On Windows, WebView2 (preinstalled on Windows 11) and MSVC build tools are used. No Node.js or npm build step is required.

```bash
cargo run -p singalong-desktop
```

Run the DSP & engine unit tests:

```bash
cargo test
```

## Layout

- `crates/singalong-core` — pure Rust audio engine (`cpal` + lock-free `rtrb` ring buffer) and vocal DSP
- `apps/desktop` — native Tauri v2 desktop wrapper and static HTML/CSS/JS interface

## License

MIT
