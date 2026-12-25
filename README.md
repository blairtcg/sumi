<a id="top"></a>

<div align="center">
  <img src="assets/IMG_8182.png" alt="Sumi logo" width="200">
  <h2>Image renderer for @Blair!</h2>

[![Last commit](https://www.shieldcn.dev/github/last-commit/blairtcg/sumi.svg?variant=secondary&size=sm&font=space-grotesk&color=bde0fe)](https://github.com/blairtcg/sumi/commits/main)
[![Commits](https://www.shieldcn.dev/github/commits/blairtcg/sumi.svg?variant=secondary&size=sm&font=space-grotesk&color=a8e6cf&labelColor=a8e6cf)](https://github.com/blairtcg/sumi/commits/main)
[![Release](https://www.shieldcn.dev/github/release/blairtcg/sumi.svg?size=sm&font=space-grotesk&color=ffb5a2&labelColor=ffb5a2)](https://github.com/blairtcg/sumi/releases)
[![Rust version](https://shieldcn.dev/badge/rust%20v1.87-fde293.svg?font=space-grotesk&logo=rust)](https://github.com/rust-lang/rust/releases/tag/1.87.0)

</div>

In upcoming versions, sumi would most likely support profile card creation and top.gg/release card banner previews.

## Winslop setup

Download and run rustup-init.exe from <https://rustup.rs/>

> [!IMPORTANT]
> make sure you install the c/c++ build tools (tick the visual studio build tools checkbox) when setting up rust, as sumi requires a C compiler to build.

> [!NOTE]
> if you are contributing to sumi, make sure your code passes [clippy and fmt checks](https://github.com/blairtcg/sumi/blob/main/.github/workflows/clippy.yml), [just](https://github.com/casey/just) is also recommended <kbd>cargo install just</kbd>

<div align="center">

<img src="https://i.ibb.co.com/zTYV5dC0/IMG-8622.png" alt="sumimi" width="700">

<img src="assets/IMG_8783.png" alt="Sumi drop image" width="700">

</div>

## Benches

| Component   | Specification                                      |
| :---------- | :------------------------------------------------- |
| **CPU**     | Intel Xeon Platinum 8573C (2 Cores / 4 vCPUs)      |
| **RAM**     | 15 GiB                                             |
| **OS**      | Ubuntu 26.04.1 LTS                                 |
| **Payload** | WebP (~305 KB / response, `Q92 M0 seg4 aq100 af0`) |

### Results [1]

| Profile                   | Duration | RPS       | Throughput | Avg Latency | Stdev     | Max Latency |
| :------------------------ | :------- | :-------- | :--------- | :---------- | :-------- | :---------- |
| **4 Threads / 4 Conns**   | 10s      | **35.67** | 10.87 MB/s | 111.40 ms   | 9.87 ms   | 170.23 ms   |
| **4 Threads / 100 Conns** | 30s      | **36.37** | 11.09 MB/s | 2.63 s      | 448.87 ms | 2.88 s      |

<details>
<summary>raw wrk</summary>

```text
Running 10s test @ http://localhost:6767
  4 threads and 4 connections
  Thread Stats   Avg      Stdev     Max   +/- Stdev
    Latency   111.40ms    9.87ms 170.23ms   68.61%
    Req/Sec     9.34      1.67    10.00     88.30%
  360 requests in 10.09s, 109.68MB read
Requests/sec:     35.67
Transfer/sec:     10.87MB

Running 30s test @ http://localhost:6767
  4 threads and 100 connections
  Thread Stats   Avg      Stdev     Max   +/- Stdev
    Latency     2.63s   448.87ms   2.88s    92.78%
    Req/Sec    28.72     13.79    50.00     80.11%
  1094 requests in 30.08s, 333.52MB read
Requests/sec:     36.37
Transfer/sec:     11.09MB
```

</details>

## butteraugli

Instead of manual testing for webp quality settings, we use [Butteraugli](https://github.com/google/butteraugli) the psychovisual estimation tool designed by _Jyrki Alakuijala_ (creator of Zopfli at Google!)

Butteraugli calculates the difference of two images and scores the differences of them on whatever the human eye can notice (aka shitty compression artifacts etc).

## ssimulacra2

[ssimulacra2](https://github.com/cloudinary/ssimulacra2), the more modern alternative of butteraugli gives similar results as well. You can see the main differences of the 2 tools explained nicely by _Jon Sneyer_ (the creator of ssimu2) in [Cloudinary's blog](https://cloudinary.com/blog/detecting_the_psychovisual_impact_of_compression_related_artifacts_using_ssimulacra#butteraugli)

### Results [2]

- 261 configs were tested

| config                             |      ssim2 |   zoom_wst |    butter | light_edg |   a_rmse |         size |      encode |
| :--------------------------------- | ---------: | ---------: | --------: | --------: | -------: | -----------: | ----------: |
| `Q80 M0 seg1 aq85 af0` (legacy)    |     80.287 |     79.196 |     2.613 |     2.245 |     0.51 |     336.7 KB |     54.1 ms |
| **`Q92 M0 seg4 aq100 af0` (prod)** | **86.163** | **87.411** | **2.345** | **1.379** | **0.00** | **314.9 KB** | **59.4 ms** |
| `Q92 M0 seg4 aq100 af1` (prev)     |     86.163 |     87.411 |     2.345 |     1.379 |     0.00 |     314.9 KB |     77.0 ms |

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/encoder-pareto.svg">
  <img src="assets/encoder-pareto-light.svg" alt="ssimulacra2 vs encode time" width="840">
</picture>

</div>

## nvidia flip
 
[FLIP](https://github.com/NVlabs/flip) is Nvidia's difference evaluator that maps where human eyes actually notice errors (card corners, halos, text edges) instead of just spitting out one score.
 
### Results [3]
 
| config                             |         size |   mean flip | p99 flip | max flip |
| :--------------------------------- | -----------: | ----------: | -------: | -------: |
| `Q80 M0 seg1 aq85 af0` (legacy)    |     339.5 KB |     0.05784 |   0.2863 |   0.5253 |
| **`Q92 M0 seg4 aq100 af0` (prod)** | **316.1 KB** | **0.04341** | **0.2299** | **0.5072** |

Our current prod settings cut mean flip by 25% while shrinking the file by 23.4 KB (and drops to `0.0331` at `800x572` / `0.0245` at `400x286` mobile size).

## Run butteraugli/ssimu2

```powershell
just butter
```

```powershell
just simmulacra2
```

Make sure to set correct directory to cards

## Build sumi

```powershell
just build
```

Build binary with release flags

## Start sumi

Run binary in background with logs

By default, sumi binds to **`127.0.0.1:8888`** (change it with `HOST`, `PORT`, or `CARDS_DIR`).

```powershell
just start
```

## Kill sumi

```powershell
just kill
```

------- to list running renderer processes

```powershell
just list
```

<p align="right"><a href="#top">↑ back to top</a></p>
