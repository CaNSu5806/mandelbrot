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
| depth 0 | 48 | 64 | 1 | 1/63 | 62 | 4.3 | 4.2 | 6.3 | 6.8 | 168.4 | 0.5 % | 12.6 % | 0 of 15000 |
| depth 5 | 48 | 64 | 1 | 63/63 | 0 | 14.5 | 14.1 | 15.8 | 25.3 | 196.3 | 1.9 % | 14.7 % | 0 of 15000 |
| depth 0 | 48 | 64 | 16 | 16/1008 | 992 | 38.5 | 37.6 | 42.5 | 61.1 | 231.8 | 4.6 % | 17.4 % | 0 of 15000 |
| depth 5 | 48 | 64 | 16 | 1008/1008 | 0 | 199.7 | 200.8 | 231.8 | 334.0 | 1047.2 | 25.1 % | 78.5 % | 0 of 15000 |
| depth 5, both LFOs | 48 | 64 | 16 | 1008/1008 | 0 | 326.4 | 318.7 | 388.9 | 539.5 | 1265.5 | 40.5 % | 94.9 % | 0 of 15000 |
| depth 5, dense automation | 48 | 64 | 16 | 1008/1008 | 0 | 339.1 | 337.1 | 404.4 | 522.9 | 1030.4 | 39.2 % | 77.3 % | 0 of 15000 |
| depth 0 | 48 | 128 | 1 | 1/63 | 62 | 7.4 | 7.0 | 8.3 | 9.2 | 194.7 | 0.3 % | 7.3 % | 0 of 7500 |
| depth 5 | 48 | 128 | 1 | 63/63 | 0 | 27.8 | 28.2 | 30.3 | 46.5 | 215.3 | 1.7 % | 8.1 % | 0 of 7500 |
| depth 0 | 48 | 128 | 16 | 16/1008 | 992 | 79.6 | 78.9 | 88.5 | 145.7 | 306.1 | 5.5 % | 11.5 % | 0 of 7500 |
| depth 5 | 48 | 128 | 16 | 1008/1008 | 0 | 392.9 | 395.0 | 463.4 | 581.5 | 1011.5 | 21.8 % | 37.9 % | 0 of 7500 |
| depth 5, both LFOs | 48 | 128 | 16 | 1008/1008 | 0 | 646.1 | 653.6 | 745.0 | 865.8 | 1689.5 | 32.5 % | 63.4 % | 0 of 7500 |
| depth 5, dense automation | 48 | 128 | 16 | 1008/1008 | 0 | 672.4 | 676.3 | 780.8 | 949.9 | 1810.5 | 35.6 % | 67.9 % | 0 of 7500 |
| depth 0 | 48 | 512 | 1 | 1/63 | 62 | 34.9 | 30.0 | 60.2 | 98.4 | 245.4 | 0.9 % | 2.3 % | 0 of 1875 |
| depth 5 | 48 | 512 | 1 | 63/63 | 0 | 115.2 | 113.0 | 127.1 | 191.0 | 266.1 | 1.8 % | 2.5 % | 0 of 1875 |
| depth 0 | 48 | 512 | 16 | 16/1008 | 992 | 322.7 | 319.9 | 402.4 | 565.3 | 737.6 | 5.3 % | 6.9 % | 0 of 1875 |
| depth 5 | 48 | 512 | 16 | 1008/1008 | 0 | 1579.8 | 1588.6 | 1825.2 | 2104.2 | 3421.5 | 19.7 % | 32.1 % | 0 of 1875 |
| depth 5, both LFOs | 48 | 512 | 16 | 1008/1008 | 0 | 2569.3 | 2601.0 | 2903.2 | 3300.7 | 4531.8 | 30.9 % | 42.5 % | 0 of 1875 |
| depth 5, dense automation | 48 | 512 | 16 | 1008/1008 | 0 | 2683.7 | 2709.8 | 3034.7 | 3358.0 | 4908.8 | 31.5 % | 46.0 % | 0 of 1875 |
| depth 0 | 96 | 64 | 1 | 1/63 | 62 | 4.1 | 3.8 | 6.1 | 9.7 | 187.7 | 1.5 % | 28.2 % | 0 of 30000 |
| depth 5 | 96 | 64 | 1 | 63/63 | 0 | 13.3 | 12.8 | 14.5 | 20.1 | 227.7 | 3.0 % | 34.1 % | 0 of 30000 |
| depth 0 | 96 | 64 | 16 | 16/1008 | 992 | 39.8 | 39.6 | 44.6 | 65.7 | 345.6 | 9.9 % | 51.8 % | 0 of 30000 |
| depth 5 | 96 | 64 | 16 | 1008/1008 | 0 | 196.7 | 197.6 | 225.1 | 338.3 | 1141.7 | 50.8 % | 171.3 % | 1 of 30000 |
| depth 5, both LFOs | 96 | 64 | 16 | 1008/1008 | 0 | 321.3 | 324.8 | 373.1 | 502.0 | 1596.5 | 75.3 % | 239.5 % | 30 of 30000 |
| depth 5, dense automation | 96 | 64 | 16 | 1008/1008 | 0 | 346.3 | 340.7 | 436.8 | 592.4 | 2554.8 | 88.9 % | 383.2 % | 135 of 30000 |
| depth 0 | 96 | 128 | 1 | 1/63 | 62 | 8.8 | 8.4 | 9.7 | 18.2 | 168.9 | 1.4 % | 12.7 % | 0 of 15000 |
| depth 5 | 96 | 128 | 1 | 63/63 | 0 | 28.4 | 27.6 | 32.6 | 48.0 | 286.3 | 3.6 % | 21.5 % | 0 of 15000 |
| depth 0 | 96 | 128 | 16 | 16/1008 | 992 | 83.4 | 81.9 | 99.3 | 158.0 | 402.2 | 11.9 % | 30.2 % | 0 of 15000 |
| depth 5 | 96 | 128 | 16 | 1008/1008 | 0 | 402.9 | 398.5 | 484.7 | 618.0 | 1268.1 | 46.3 % | 95.1 % | 0 of 15000 |
| depth 5, both LFOs | 96 | 128 | 16 | 1008/1008 | 0 | 635.8 | 640.3 | 738.2 | 895.3 | 5593.0 | 67.1 % | 419.5 % | 6 of 15000 |
| depth 5, dense automation | 96 | 128 | 16 | 1008/1008 | 0 | 672.1 | 679.0 | 778.8 | 922.6 | 2666.5 | 69.2 % | 200.0 % | 9 of 15000 |
| depth 0 | 96 | 512 | 1 | 1/63 | 62 | 29.4 | 28.6 | 32.6 | 44.7 | 324.3 | 0.8 % | 6.1 % | 0 of 3750 |
| depth 5 | 96 | 512 | 1 | 63/63 | 0 | 105.4 | 102.1 | 122.0 | 199.4 | 417.6 | 3.7 % | 7.8 % | 0 of 3750 |
| depth 0 | 96 | 512 | 16 | 16/1008 | 992 | 316.8 | 319.2 | 373.5 | 508.2 | 1258.2 | 9.5 % | 23.6 % | 0 of 3750 |
| depth 5 | 96 | 512 | 16 | 1008/1008 | 0 | 1546.0 | 1565.4 | 1764.8 | 1975.3 | 5404.6 | 37.0 % | 101.3 % | 1 of 3750 |
| depth 5, both LFOs | 96 | 512 | 16 | 1008/1008 | 0 | 2528.3 | 2563.4 | 2861.2 | 3150.3 | 3954.5 | 59.1 % | 74.1 % | 0 of 3750 |
| depth 5, dense automation | 96 | 512 | 16 | 1008/1008 | 0 | 2670.4 | 2709.8 | 2995.8 | 3477.4 | 4925.3 | 65.2 % | 92.3 % | 0 of 3750 |

## MB-11 target case, 10 minutes of audio

Target: p99 ≤ 50 % of the 2.667 ms deadline and max < 100 %, 48 kHz, 128-frame blocks, 16 voices at depth 5.

| Case | kHz | Block | Voices | Partials sounding/candidates | Not sounding | Mean µs | p50 µs | p95 µs | p99 µs | Max µs | p99 of deadline | Max of deadline | Blocks over deadline |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| MB-11 target: depth 5 | 48 | 128 | 16 | 1008/1008 | 0 | 390.1 | 388.0 | 469.1 | 607.7 | 6261.7 | 22.8 % | 234.8 % | 9 of 225000 |

p99 is 22.8 % of the deadline (within the target); the slowest block was 234.8 % (ABOVE the target on this machine); 9 of 225000 blocks exceeded the deadline.
