use super::*;

// Run the production thumbnail and upload path, including the brightness
// limits. No external artwork or sign-in required.
fn artwork_fixture(app: &mut GlassApp, rgb: [u8; 3], split: bool) {
    let image = image::RgbImage::from_fn(128, 128, |x, _| {
        let color = if split && x < 38 { [24, 84, 218] } else { rgb };
        image::Rgb(color)
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let image = decode_artwork("preview://cover/800/800".into(), png.get_ref()).unwrap();
    app.pending_artwork.lock().push(image);
}

#[tokio::test]
#[ignore = "requires a GPU; check page and player with pale, split and dark artwork"]
async fn artwork_behind_text() {
    use am_config::DesignStyle::{Frosted, LiquidGlass, Solid};
    let services = services().await;
    let (w, h) = (1280, 900);
    for (name, rgb, split, dark, style) in [
        ("white", [250, 250, 250], false, true, LiquidGlass),
        ("pink", [252, 207, 242], false, true, LiquidGlass),
        ("split", [246, 246, 246], true, true, LiquidGlass),
        ("dark", [10, 10, 12], false, false, LiquidGlass),
        ("frosted", [255, 250, 249], false, true, Frosted),
        ("solid", [255, 255, 255], false, true, Solid),
    ] {
        let mut app = preview_app(services.clone());
        {
            let mut state = app.app.lock();
            state.dark = dark;
            state.screen = Screen::Settings;
            state.services.config.lock().ui.design = style;
        }
        let mut host = Headless::new(w, h, 1.).unwrap();
        app.setup(&mut host.ctx);
        artwork_fixture(&mut app, rgb, split);
        host.settle(&mut app, 1.25);
        assert!(crate::song_tone::strength() > 0.95);
        save_preview(&host, w, h, &format!("contrast-{name}"));
        let pixels = host.pixels();
        let luma = |x: usize, y: usize| {
            let start = (y * w as usize + x) * 4;
            let [r, g, b] = [0, 1, 2].map(|i| f32::from(pixels[start + i]) / 255.);
            Color::rgb(r, g, b).luma()
        };
        // Empty points between controls in the page margin and player well.
        let page = luma(1190, 98);
        let player = luma(638, 842);
        println!("{name}: page {page:.3}, player {player:.3}");
        if dark {
            assert!(page < 0.27 && player < 0.37, "{name}");
        } else {
            assert!(page > 0.80 && player > 0.70, "{name}");
        }
    }
    services.engine.shutdown();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn airplay_stays_blue_over_warm_artwork_while_paused() {
    let services = services().await;
    for width in [390, 1280] {
        let mut app = preview_app(services.clone());
        let mut host = Headless::new(width, 820, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        artwork_fixture(&mut app, [236, 80, 16], false);
        for connected in [false, true, false] {
            drop(app.app.lock().update(Message::AirPlayChoice(Ok(connected))));
            host.settle(&mut app, 0.8);
            let center = host
                .ctx
                .access_nodes()
                .iter()
                .find(|node| node.label == "AirPlay")
                .expect("AirPlay button")
                .rect
                .center();
            let pixels = host.pixels();
            let blue = pixels.chunks_exact(4).enumerate().any(|(i, rgb)| {
                let x = (i % width as usize) as f32;
                let y = (i / width as usize) as f32;
                (x - center.x).abs() < 10.
                    && (y - center.y).abs() < 10.
                    && rgb[0] < 30
                    && (100..150).contains(&rgb[1])
                    && rgb[2] > 235
            });
            assert_eq!(blue, connected, "AirPlay tint at width {width}");
        }
    }
    services.engine.shutdown();
}
