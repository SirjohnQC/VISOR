//! Painting the tuning window: the bitmap upload and everything drawn between
//! `BeginDraw` and `EndDraw`.

use super::*;

impl TuningWindow {
    /// Upload the newest luminance frame into a reusable D2D bitmap.
    ///
    /// The frame is one byte per pixel and D2D wants four, so it is expanded
    /// into a scratch buffer kept between frames. At 10 fps a fresh
    /// allocation per frame would be the most expensive thing in an otherwise
    /// 1 Hz program.
    pub(super) fn upload(
        &self,
        t: &ID2D1HwndRenderTarget,
        f: &PreviewFrame,
    ) -> Option<ID2D1Bitmap> {
        let (w, h) = (f.width, f.height);
        if f.luma.len() < (w * h) as usize {
            return None;
        }
        // A repaint for a drag or the rail's progress bar shows the same
        // frame; copying it again cost about 2 ms per paint.
        if !self.frame_fresh.replace(false)
            && let Some((b, bw, bh)) = self.bitmap.borrow().as_ref()
            && (*bw, *bh) == (w, h)
        {
            return Some(b.clone());
        }
        let mut bgra = self.bgra.borrow_mut();
        bgra.resize((w * h * 4) as usize, 0);
        for (i, &l) in f.luma.iter().enumerate().take((w * h) as usize) {
            let o = i * 4;
            bgra[o] = l;
            bgra[o + 1] = l;
            bgra[o + 2] = l;
            bgra[o + 3] = 0xFF;
        }

        let mut slot = self.bitmap.borrow_mut();
        let same = matches!(slot.as_ref(), Some((_, bw, bh)) if *bw == w && *bh == h);
        if !same {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            // SAFETY: `bgra` holds exactly w*h*4 bytes and outlives the call.
            let made = unsafe {
                t.CreateBitmap(
                    D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    Some(bgra.as_ptr() as *const core::ffi::c_void),
                    w * 4,
                    &props,
                )
            };
            *slot = made.ok().map(|b| (b, w, h));
        } else if let Some((b, _, _)) = slot.as_ref() {
            // SAFETY: the bitmap is w*h and `bgra` holds exactly that many pixels.
            unsafe {
                let _ = b.CopyFromMemory(None, bgra.as_ptr() as *const core::ffi::c_void, w * 4);
            }
        }
        slot.as_ref().map(|(b, _, _)| b.clone())
    }

    /// # Safety
    /// Must be called between `BeginDraw` and `EndDraw` on `r.target`.
    pub(super) unsafe fn draw_chrome(&self, r: &Renderer, p: &Palette) {
        let t = &r.target;
        let st = self.status.borrow().clone();
        let (signal, shown, low) = self.signal();

        // SAFETY: the caller guarantees we are inside a draw pass.
        unsafe {
            let brush = |c: Rgb| -> Option<ID2D1SolidColorBrush> {
                t.CreateSolidColorBrush(&colour(c), None).ok()
            };
            let (Some(b_t1), Some(b_t2), Some(b_t3), Some(b_hair), Some(b_strong)) = (
                brush(p.t1),
                brush(p.t2),
                brush(p.t3),
                brush(p.hair),
                brush(p.strong),
            ) else {
                return;
            };
            // Chroma is spent only on the measurement. This is the one place
            // in the window that picks a saturated colour at all.
            let accent = match signal {
                SignalState::Good => p.good,
                SignalState::Marginal => p.marginal,
                SignalState::Below => p.below,
                SignalState::NoFace => p.no_signal,
                SignalState::Unavailable => p.dead,
            };
            let Some(b_accent) = brush(accent) else {
                return;
            };

            let text =
                |s: &str, f: &IDWriteTextFormat, r_: D2D_RECT_F, b: &ID2D1SolidColorBrush| {
                    let w = wide(s);
                    text_log::note(&w[..w.len() - 1], f, &r_);
                    t.DrawText(
                        &w[..w.len() - 1],
                        f,
                        &r_,
                        b,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                };
            let align = |f: &IDWriteTextFormat, a: DWRITE_TEXT_ALIGNMENT| {
                let _ = f.SetTextAlignment(a);
            };
            // A button label: centred in its rect, vertically too, and never
            // wrapped. A label that wraps does not shrink to fit, it spills a
            // second line out of the bottom of the button.
            let label = |s: &str,
                         f: &IDWriteTextFormat,
                         r_: (f32, f32, f32, f32),
                         line: f32,
                         b: &ID2D1SolidColorBrush| {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let top = r_.1 + ((r_.3 - r_.1) - line) / 2.0;
                text(s, f, rect(r_.0, top, r_.2, top + line), b);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            };

            // ---- top row: camera status ------------------------------------
            let (cam_label, cam_dot) = match st.capture {
                CaptureState::Closed => ("Camera off", p.dead),
                CaptureState::Starting => ("Camera starting\u{2026}", p.t3),
                CaptureState::Streaming => ("Camera on \u{00B7} local only", p.good),
                CaptureState::Unavailable => ("Camera unavailable", p.warn_text),
            };
            if let Some(b_dot) = brush(cam_dot) {
                let dot = D2D1_ROUNDED_RECT {
                    rect: rect(MARGIN, 17.0, MARGIN + 7.0, 24.0),
                    radiusX: 3.5,
                    radiusY: 3.5,
                };
                t.FillRoundedRectangle(&dot, &b_dot);
            }
            text(
                cam_label,
                &r.fonts.caption,
                rect(MARGIN + 14.0, 13.0, CONTENT_R, 32.0),
                &b_t2,
            );
            t.FillRectangle(&rect(0.0, 39.0, WIN_W, 40.0), &b_hair);

            // ---- status band ------------------------------------------------
            let (name, sub) = state_copy(st.state, st.dim_level);
            let dot_colour = match st.state {
                State::Active => p.good,
                State::Degraded => p.warn_text,
                State::Paused => p.t3,
                _ => p.t1,
            };
            if let Some(b_dot) = brush(dot_colour) {
                let dot = D2D1_ROUNDED_RECT {
                    rect: rect(MARGIN, 62.0, MARGIN + 8.0, 70.0),
                    radiusX: 4.0,
                    radiusY: 4.0,
                };
                t.FillRoundedRectangle(&dot, &b_dot);
            }
            let b_name = if st.state == State::Degraded {
                brush(p.warn_text).unwrap_or_else(|| b_t1.clone())
            } else {
                b_t1.clone()
            };
            text(name, &r.fonts.title, rect(38.0, 53.0, 320.0, 80.0), &b_name);
            text(
                &sub,
                &r.fonts.caption,
                rect(MARGIN, 80.0, CONTENT_R, 100.0),
                &b_t2,
            );

            // ---- plate --------------------------------------------------------
            let plate = self.plate();
            let mid = (plate.1 + plate.3) / 2.0;
            let plate_rr = D2D1_ROUNDED_RECT {
                rect: rect(plate.0, plate.1, plate.2, plate.3),
                radiusX: 10.0,
                radiusY: 10.0,
            };
            if let Some(b_plate) = brush(p.plate) {
                t.FillRoundedRectangle(&plate_rr, &b_plate);
            }
            t.DrawRoundedRectangle(&plate_rr, &b_hair, 1.0, None);
            // The plate is dark in every theme, so what sits on it takes its
            // colours from `on_plate`, not the window's theme.
            let pp = p.on_plate();
            let (Some(b_pt1), Some(b_pt2), Some(b_pt3), Some(b_pstrong)) =
                (brush(pp.t1), brush(pp.t2), brush(pp.t3), brush(pp.strong))
            else {
                return;
            };
            align(&r.fonts.body, DWRITE_TEXT_ALIGNMENT_LEADING);

            // The gauge is aligned to the VIDEO, not the plate: with a
            // letterboxed frame the two differ, and the caliper-to-gauge link
            // is only honest if a height on the left means the same height on
            // the right.
            self.gauge_extent.set((plate.1, plate.3));
            let person = self.person_mode();
            let threshold = self.threshold_now();
            let mut edge = false;

            let frame = self.frame.borrow();
            if let Some(f) = frame.as_ref().filter(|f| f.width > 0 && f.height > 0) {
                let (pw, ph) = (plate.2 - plate.0, plate.3 - plate.1);
                let scale = (pw / f.width as f32).min(ph / f.height as f32);
                let (dw, dh) = (f.width as f32 * scale, f.height as f32 * scale);
                let (dx, dy) = (plate.0 + (pw - dw) / 2.0, plate.1 + (ph - dh) / 2.0);
                self.gauge_extent.set((dy, dy + dh));
                edge = counts_by_edge(f, person, &self.desk_rule());

                if let Some(bmp) = self.upload(t, f) {
                    t.DrawBitmap(
                        &bmp,
                        Some(&rect(dx, dy, dx + dw, dy + dh)),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }

                let dash = self
                    .d2d
                    .CreateStrokeStyle(
                        &windows::Win32::Graphics::Direct2D::D2D1_STROKE_STYLE_PROPERTIES {
                            dashStyle: windows::Win32::Graphics::Direct2D::D2D1_DASH_STYLE_DASH,
                            ..Default::default()
                        },
                        None,
                    )
                    .ok();
                let ghost = match (signal, &dash) {
                    (SignalState::Below, Some(d)) if !edge => {
                        ghost_box(f, person, threshold).map(|g| (g, d))
                    }
                    _ => None,
                };
                draw_overlays(
                    t,
                    p,
                    f,
                    Fit { dx, dy, scale },
                    &b_accent,
                    &r.fonts.micro,
                    ghost,
                    &self.desk_rule(),
                );

                if let Some(b_scrim) = brush(Rgb(0, 0, 0)) {
                    t.FillRectangle(
                        &rect(plate.0 + 1.0, plate.3 - 25.0, plate.2 - 1.0, plate.3 - 1.0),
                        &b_scrim,
                    );
                }
                // `micro` is shared with the rail's tick labels, which leave it
                // centred; this banner reads from the left, so say so on every
                // draw rather than inherit whatever the last frame left behind.
                align(&r.fonts.micro, DWRITE_TEXT_ALIGNMENT_LEADING);
                text(
                    "Tuning \u{2014} VISOR will not dim while the preview is on.",
                    &r.fonts.micro,
                    rect(plate.0 + 10.0, plate.3 - 19.0, plate.2, plate.3 - 3.0),
                    &b_pt2,
                );
            } else {
                let (message, detail) = match (self.preview_on.get(), st.capture) {
                    (false, _) => (
                        "Preview off",
                        "VISOR uses the camera for presence detection when your input goes idle.",
                    ),
                    (true, CaptureState::Unavailable) => (
                        "Camera unavailable",
                        "Check that the webcam is connected and available.",
                    ),
                    (true, _) => (
                        "Waiting for camera frames",
                        "Dimming is suspended while the preview is on.",
                    ),
                };
                text(
                    message,
                    &r.fonts.body,
                    rect(plate.0 + 104.0, mid - 32.0, plate.2, mid - 8.0),
                    &b_pt2,
                );
                text(
                    detail,
                    &r.fonts.caption,
                    rect(plate.0 + 40.0, mid - 6.0, plate.2 - 40.0, mid + 34.0),
                    &b_pt3,
                );
            }

            let btn = self.preview_btn();
            let btn_r = D2D1_ROUNDED_RECT {
                rect: rect(btn.0, btn.1, btn.2, btn.3),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            if self.preview_on.get() {
                // Over live video the button needs its own ground or it is
                // unreadable against whatever happens to be behind it.
                if let Some(b_bg) = brush(pp.surface) {
                    t.FillRoundedRectangle(&btn_r, &b_bg);
                }
            }
            t.DrawRoundedRectangle(&btn_r, &b_pstrong, 1.0, None);
            label(
                if self.preview_on.get() {
                    "Turn off preview"
                } else {
                    "Turn on preview"
                },
                &r.fonts.caption,
                btn,
                16.0,
                &b_pt1,
            );
            drop(frame);

            // ---- gauge and readout ---------------------------------------------
            let m = Measure {
                signal,
                shown,
                low,
                accent,
                edge,
            };
            self.draw_gauge(r, p, m);
            self.draw_readout(r, p, m);
            self.draw_rails(r, p);
            let ed = self.edits.get();

            // ---- sequence -----------------------------------------------------
            text(
                "Time since last input",
                &r.fonts.section,
                rect(MARGIN, 424.0, 200.0, 440.0),
                &b_t3,
            );
            align(&r.fonts.micro, DWRITE_TEXT_ALIGNMENT_TRAILING);
            text(
                "+ = time with nobody seen",
                &r.fonts.micro,
                rect(200.0, 424.0, CONTENT_R, 440.0),
                &b_t2,
            );

            let axis = rail_axis();
            align(&r.fonts.micro, DWRITE_TEXT_ALIGNMENT_CENTER);
            for (seconds, label) in [
                (5.0, "5 s"),
                (10.0, "10 s"),
                (30.0, "30 s"),
                (60.0, "1 min"),
                (300.0, "5 min"),
                (900.0, "15 min"),
                (3600.0, "1 h"),
            ] {
                let x = axis.pixel_of(seconds);
                text(
                    label,
                    &r.fonts.micro,
                    rect(x - 20.0, 441.0, x + 20.0, 456.0),
                    &b_t2,
                );
                t.FillRectangle(&rect(x, 456.0, x + 1.0, 461.0), &b_hair);
            }
            self.draw_rail(t, p, &b_hair, &b_strong, &b_t1, ed);

            for field in timing_edit::TimingField::ALL {
                let (left, top, right, bottom) = field.bounds();
                text(
                    field.label(),
                    &r.fonts.caption,
                    rect(left, 507.0, right, top),
                    &b_t2,
                );
                text(
                    &format!("{}{}", field.prefix(), timing_text(field.seconds(ed))),
                    &r.fonts.body_strong,
                    rect(left, top, right, bottom),
                    &b_t1,
                );
            }

            // ---- dim level ----------------------------------------------------
            text(
                "Dim to",
                &r.fonts.caption,
                rect(MARGIN, 548.0, 74.0, 566.0),
                &b_t2,
            );
            let bar = D2D1_ROUNDED_RECT {
                rect: rect(74.0, 552.0, 330.0, 560.0),
                radiusX: 4.0,
                radiusY: 4.0,
            };
            if let Some(b_dim) = brush(crate::ui::theme::dim_fill(p, ed.dim_level)) {
                t.FillRoundedRectangle(&bar, &b_dim);
            }
            t.DrawRoundedRectangle(&bar, &b_hair, 1.0, None);
            let dx = dim_axis().pixel_of(ed.dim_level as f32);
            let dh = D2D1_ROUNDED_RECT {
                rect: rect(dx - 6.0, 549.0, dx + 6.0, 563.0),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            t.FillRoundedRectangle(&dh, &b_t1);
            align(&r.fonts.body_strong, DWRITE_TEXT_ALIGNMENT_TRAILING);
            text(
                &format!("{}%", ed.dim_level),
                &r.fonts.body_strong,
                rect(300.0, 547.0, CONTENT_R, 566.0),
                &b_t1,
            );
            align(&r.fonts.body_strong, DWRITE_TEXT_ALIGNMENT_LEADING);

            // ---- display --------------------------------------------------------
            text(
                "D I S P L A Y",
                &r.fonts.section,
                rect(MARGIN, 586.0, CONTENT_R, 602.0),
                &b_t3,
            );
            let (what, how) = diagnostics(&st);
            text(
                &what,
                &r.fonts.caption,
                rect(MARGIN, 606.0, CONTENT_R, 622.0),
                &b_t2,
            );
            text(
                &how,
                &r.fonts.caption,
                rect(MARGIN, 622.0, CONTENT_R, 652.0),
                &b_t3,
            );
        }
    }

    /// The sequence rail: one axis, four markers, and a segmented track whose
    /// fill brightness *is* the screen brightness at that point on the
    /// timeline.
    ///
    /// # Safety
    /// Must be called inside a draw pass.
    unsafe fn draw_rail(
        &self,
        t: &ID2D1HwndRenderTarget,
        p: &Palette,
        hair: &ID2D1SolidColorBrush,
        strong: &ID2D1SolidColorBrush,
        handle: &ID2D1SolidColorBrush,
        e: Editable,
    ) {
        let a = rail_axis();
        let x_idle = a.pixel_of(e.idle_grace);
        let x_dim = a.pixel_of(e.idle_grace + e.dim_after);
        let x_away = a.pixel_of(e.idle_grace + e.away_after);
        let x_deep = a.pixel_of(e.idle_grace + e.deep_after);

        // SAFETY: caller guarantees a live draw pass.
        unsafe {
            let outline = D2D1_ROUNDED_RECT {
                rect: rect(MARGIN, 476.0, CONTENT_R, 504.0),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            if let Ok(geo) = self.d2d.CreateRoundedRectangleGeometry(&outline)
                && let Ok(layer) = t.CreateLayer(None)
            {
                let mut params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS {
                    contentBounds: outline.rect,
                    geometricMask: std::mem::ManuallyDrop::new(Some(geo.into())),
                    maskAntialiasMode:
                        windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: windows::Foundation::Numerics::Matrix3x2::identity(),
                    opacity: 1.0,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS_NONE,
                };
                t.PushLayer(&params, &layer);

                let seg = |x0: f32, x1: f32, c: Rgb| {
                    if x1 > x0
                        && let Ok(b) = t.CreateSolidColorBrush(&colour(c), None)
                    {
                        t.FillRectangle(&rect(x0, 477.0, x1, 503.0), &b);
                    }
                };
                seg(MARGIN, x_dim, p.level_full);
                seg(x_dim, x_away, crate::ui::theme::dim_fill(p, e.dim_level));
                seg(x_away, CONTENT_R, p.level_black);

                // Progress: a wash over the stretch already covered and a
                // cursor at "now". The accent at partial opacity reads on the
                // white, grey and black segments alike, in both themes.
                if let Some(progress) = self.progress.get() {
                    let x = a
                        .pixel_of(progress.secs_at(std::time::Instant::now()))
                        .clamp(MARGIN, CONTENT_R);
                    let (r, g, b) = p.focus.to_f32();
                    if let Ok(wash) =
                        t.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a: 0.30 }, None)
                    {
                        t.FillRectangle(&rect(MARGIN, 477.0, x, 503.0), &wash);
                    }
                    if let Ok(cursor) = t.CreateSolidColorBrush(&colour(p.focus), None) {
                        t.FillRectangle(&rect(x - 1.0, 477.0, x + 1.0, 503.0), &cursor);
                    }
                }
                t.PopLayer();
                // SAFETY: `params` is not used again; `geometricMask` holds the
                // one reference `geo.into()` moved in, which nothing else frees.
                std::mem::ManuallyDrop::drop(&mut params.geometricMask);
            }
            t.DrawRoundedRectangle(&outline, hair, 1.0, None);

            // The powered-down tail: an outline and a label rather than a
            // colour, so "black" and "off" are told apart without chroma.
            t.FillRectangle(&rect(x_deep, 477.0, x_deep + 1.0, 503.0), strong);

            // The camera-opens dot sits on the track's top edge.
            if let Ok(b) = t.CreateSolidColorBrush(&colour(p.good), None) {
                let dot = D2D1_ROUNDED_RECT {
                    rect: rect(x_idle - 3.0, 474.0, x_idle + 3.0, 480.0),
                    radiusX: 3.0,
                    radiusY: 3.0,
                };
                t.FillRoundedRectangle(&dot, &b);
            }

            for x in [x_idle, x_dim, x_away, x_deep] {
                let h = D2D1_ROUNDED_RECT {
                    rect: rect(x - 7.0, 462.0, x + 7.0, 476.0),
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                t.FillRoundedRectangle(&h, handle);
            }
        }
    }
}
