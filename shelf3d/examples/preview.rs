//! Render the shelf to a PNG from a folder of cover JPEGs, to tune the look without the app.
//! cargo run -p shelf3d --example preview -- <covers dir> <out.png> [pos] [w] [h]
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let pos: f32 = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(6.0);
    let w: usize = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(1400);
    let h: usize = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(380);
    let mut files: Vec<_> = std::fs::read_dir(&a[0]).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with("_256.jpg")).collect();
    files.sort();
    let texs: Vec<shelf3d::Tex> = files
        .iter()
        .take(90)
        .map(|p| {
            let im = image::open(p).unwrap().to_rgba8();
            shelf3d::Tex { w: im.width() as usize, h: im.height() as usize, rgba: im.into_raw() }
        })
        .collect();
    let mut look = shelf3d::Look::default();
    if let Ok(v) = std::env::var("LOOK") {
        let n: Vec<f32> = v.split(',').map(|x| x.parse().unwrap()).collect();
        look = shelf3d::Look { near: n[0], step: n[1], curve: n[2], yaw: n[3], yaw_sweep: n[4], thick: n[5], focal: n[6], reflect: look.reflect };
    }
    let reach = shelf3d::reach(w as f32, h as f32, &look);
    let items: Vec<shelf3d::Item> = texs
        .iter()
        .enumerate()
        .filter(|(i, _)| (*i as f32 - pos).abs() <= reach)
        .map(|(i, t)| shelf3d::Item { idx: i as i32, d: i as f32 - pos, tex: Some(t), blank: [0.3; 3] })
        .collect();
    let t0 = std::time::Instant::now();
    let mut f = shelf3d::render(w, h, &items, &look);
    for _ in 0..9 {
        f = shelf3d::render(w, h, &items, &look);
    }
    eprintln!("{} items in {:.1} ms", items.len(), t0.elapsed().as_secs_f64() * 100.0);
    // Over a dark backdrop so the reflection shows.
    let mut out = image::RgbImage::new(w as u32, h as u32);
    for (i, p) in out.pixels_mut().enumerate() {
        let a = f.px[i * 4 + 3] as f32 / 255.0;
        let bg = 28.0 + 10.0 * (i / w) as f32 / h as f32;
        *p = image::Rgb(std::array::from_fn(|c| (f.px[i * 4 + c] as f32 + bg * (1.0 - a)) as u8));
    }
    out.save(&a[1]).unwrap();
}
