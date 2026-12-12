# Benchmark (MB-11)

`cargo xtask bench --seconds 20 --target-minutes 10`, Mandelbrot 0.1.0.

* CPU: 12th Gen Intel(R) Core(TM) i7-12650H (1 logical cores)
* OS: linux 5.15.167.4-microsoft-standard-WSL2
* CPUs this run was allowed on: 4
* Compiler: Rust 1.99.0 (b940084d7 2026-09-28) (release profile: opt-level 3, thin LTO), target `x86_64-unknown-linux-gnu`
* Measured: wall-clock time of each `Engine::process_block` call on one thread at normal priority. Each case plays
  its voices on low keys so that no partial is masked: "depth 5" evaluates all 63 partials of every voice.
* Blocks are processed back to back, faster than real time: "20 seconds" and "10 minutes" are lengths of audio,
  not of the run, and the caches stay warmer than they would between the callbacks of an audio device.

This is a software measurement on a shared machine, not a real-time device test. A block that took longer than
its deadline here was usually pre-empted by the operating system; with an audio device it would be an xrun, and
that gate needs real hardware (see `PROGRESS.md`).

| Case | kHz | Block | Voices | Partials sounding/candidates | Not sounding | Mean µs | p50 µs | p95 µs | p99 µs | Max µs | p99 of deadline | Max of deadline | Blocks over deadline |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| depth 0 | 48 | 64 | 1 | 1/63 | 62 | 4.1 | 4.0 | 4.4 | 5.2 | 123.2 | 0.4 % | 9.2 % | 0 of 15000 |
| depth 5 | 48 | 64 | 1 | 63/63 | 0 | 14.0 | 14.2 | 15.1 | 20.8 | 185.2 | 1.6 % | 13.9 % | 0 of 15000 |
| depth 0 | 48 | 64 | 16 | 16/1008 | 992 | 41.2 | 41.0 | 47.8 | 71.6 | 305.6 | 5.4 % | 22.9 % | 0 of 15000 |
| depth 5 | 48 | 64 | 16 | 1008/1008 | 0 | 199.6 | 198.9 | 230.4 | 328.2 | 2468.7 | 24.6 % | 185.1 % | 1 of 15000 |
| depth 5, both LFOs | 48 | 64 | 16 | 1008/1008 | 0 | 329.4 | 334.6 | 378.1 | 474.5 | 1237.6 | 35.6 % | 92.8 % | 0 of 15000 |
| depth 5, dense automation | 48 | 64 | 16 | 1008/1008 | 0 | 340.8 | 330.5 | 422.0 | 545.9 | 1257.5 | 40.9 % | 94.3 % | 0 of 15000 |
| depth 0 | 48 | 128 | 1 | 1/63 | 62 | 7.3 | 7.0 | 8.0 | 8.9 | 190.6 | 0.3 % | 7.1 % | 0 of 7500 |
| depth 5 | 48 | 128 | 1 | 63/63 | 0 | 27.4 | 27.5 | 30.2 | 38.7 | 282.8 | 1.5 % | 10.6 % | 0 of 7500 |
| depth 0 | 48 | 128 | 16 | 16/1008 | 992 | 80.5 | 80.3 | 91.3 | 151.0 | 554.1 | 5.7 % | 20.8 % | 0 of 7500 |
| depth 5 | 48 | 128 | 16 | 1008/1008 | 0 | 398.0 | 407.8 | 454.1 | 554.6 | 1017.0 | 20.8 % | 38.1 % | 0 of 7500 |
| depth 5, both LFOs | 48 | 128 | 16 | 1008/1008 | 0 | 663.0 | 670.7 | 756.4 | 921.6 | 2076.4 | 34.6 % | 77.9 % | 0 of 7500 |
| depth 5, dense automation | 48 | 128 | 16 | 1008/1008 | 0 | 673.0 | 676.5 | 770.6 | 908.9 | 1556.0 | 34.1 % | 58.3 % | 0 of 7500 |
| depth 0 | 48 | 512 | 1 | 1/63 | 62 | 33.4 | 33.3 | 35.5 | 43.9 | 207.4 | 0.4 % | 1.9 % | 0 of 1875 |
| depth 5 | 48 | 512 | 1 | 63/63 | 0 | 104.7 | 99.7 | 121.5 | 179.1 | 387.7 | 1.7 % | 3.6 % | 0 of 1875 |
| depth 0 | 48 | 512 | 16 | 16/1008 | 992 | 336.4 | 329.1 | 413.4 | 667.1 | 1151.4 | 6.3 % | 10.8 % | 0 of 1875 |
| depth 5 | 48 | 512 | 16 | 1008/1008 | 0 | 1567.4 | 1577.0 | 1799.7 | 1986.6 | 2792.5 | 18.6 % | 26.2 % | 0 of 1875 |
| depth 5, both LFOs | 48 | 512 | 16 | 1008/1008 | 0 | 2587.5 | 2616.5 | 2926.3 | 3156.2 | 6903.2 | 29.6 % | 64.7 % | 0 of 1875 |
| depth 5, dense automation | 48 | 512 | 16 | 1008/1008 | 0 | 2694.2 | 2739.4 | 3030.3 | 3256.9 | 4599.6 | 30.5 % | 43.1 % | 0 of 1875 |
| depth 0 | 96 | 64 | 1 | 1/63 | 62 | 3.8 | 3.6 | 4.2 | 4.3 | 171.5 | 0.7 % | 25.7 % | 0 of 30000 |
| depth 5 | 96 | 64 | 1 | 63/63 | 0 | 13.7 | 13.8 | 14.9 | 21.5 | 790.9 | 3.2 % | 118.6 % | 1 of 30000 |
| depth 0 | 96 | 64 | 16 | 16/1008 | 992 | 40.4 | 41.0 | 43.3 | 63.8 | 352.4 | 9.6 % | 52.9 % | 0 of 30000 |
| depth 5 | 96 | 64 | 16 | 1008/1008 | 0 | 197.4 | 198.6 | 228.0 | 337.6 | 1597.0 | 50.6 % | 239.5 % | 7 of 30000 |
| depth 5, both LFOs | 96 | 64 | 16 | 1008/1008 | 0 | 320.7 | 320.9 | 371.0 | 491.6 | 1762.1 | 73.7 % | 264.3 % | 32 of 30000 |
| depth 5, dense automation | 96 | 64 | 16 | 1008/1008 | 0 | 334.4 | 337.2 | 384.4 | 496.1 | 1120.8 | 74.4 % | 168.1 % | 39 of 30000 |
| depth 0 | 96 | 128 | 1 | 1/63 | 62 | 7.8 | 8.1 | 8.2 | 8.7 | 122.8 | 0.6 % | 9.2 % | 0 of 15000 |
| depth 5 | 96 | 128 | 1 | 63/63 | 0 | 26.3 | 25.5 | 30.1 | 43.0 | 1034.8 | 3.2 % | 77.6 % | 0 of 15000 |
| depth 0 | 96 | 128 | 16 | 16/1008 | 992 | 78.3 | 78.5 | 88.5 | 126.4 | 622.5 | 9.5 % | 46.7 % | 0 of 15000 |
| depth 5 | 96 | 128 | 16 | 1008/1008 | 0 | 391.8 | 398.0 | 447.4 | 556.8 | 1906.0 | 41.8 % | 142.9 % | 1 of 15000 |
| depth 5, both LFOs | 96 | 128 | 16 | 1008/1008 | 0 | 639.2 | 647.9 | 734.6 | 885.3 | 2791.6 | 66.4 % | 209.4 % | 9 of 15000 |
| depth 5, dense automation | 96 | 128 | 16 | 1008/1008 | 0 | 667.0 | 674.5 | 762.7 | 920.4 | 3244.3 | 69.0 % | 243.3 % | 10 of 15000 |
| depth 0 | 96 | 512 | 1 | 1/63 | 62 | 31.2 | 30.8 | 34.6 | 64.9 | 250.3 | 1.2 % | 4.7 % | 0 of 3750 |
| depth 5 | 96 | 512 | 1 | 63/63 | 0 | 108.9 | 109.9 | 119.5 | 173.3 | 347.4 | 3.3 % | 6.5 % | 0 of 3750 |
| depth 0 | 96 | 512 | 16 | 16/1008 | 992 | 307.7 | 302.7 | 349.3 | 440.0 | 906.7 | 8.3 % | 17.0 % | 0 of 3750 |
| depth 5 | 96 | 512 | 16 | 1008/1008 | 0 | 1552.3 | 1571.5 | 1764.7 | 1959.2 | 2881.0 | 36.7 % | 54.0 % | 0 of 3750 |
| depth 5, both LFOs | 96 | 512 | 16 | 1008/1008 | 0 | 2544.2 | 2598.4 | 2847.7 | 3077.4 | 4592.0 | 57.7 % | 86.1 % | 0 of 3750 |
| depth 5, dense automation | 96 | 512 | 16 | 1008/1008 | 0 | 2657.4 | 2704.4 | 2961.6 | 3250.3 | 5127.8 | 60.9 % | 96.1 % | 0 of 3750 |

## MB-11 target case, 10 minutes of audio

Target: p99 ≤ 50 % of the 2.667 ms deadline and max < 100 %, 48 kHz, 128-frame blocks, 16 voices at depth 5.

| Case | kHz | Block | Voices | Partials sounding/candidates | Not sounding | Mean µs | p50 µs | p95 µs | p99 µs | Max µs | p99 of deadline | Max of deadline | Blocks over deadline |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| MB-11 target: depth 5 | 48 | 128 | 16 | 1008/1008 | 0 | 381.3 | 381.3 | 440.6 | 558.9 | 3416.6 | 21.0 % | 128.1 % | 1 of 225000 |

p99 is 21.0 % of the deadline (within the target); the slowest block was 128.1 % (ABOVE the target on this machine); 1 of 225000 blocks exceeded the deadline.
