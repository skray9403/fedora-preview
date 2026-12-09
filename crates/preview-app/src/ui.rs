//! GTK4 + Libadwaita dual-mode window wiring `preview-pdf` (including contact sheet,
//! drag-out page extraction, and redaction overlay), `preview-image`, and `preview-versions`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gdk4::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use preview_image::{EditGraph, EditOp, apply_alpha_mask, composite_rgba, flood_fill_erase, inspect_image_metadata, load_image, run_ephemeral_cutout, run_gegl_pipeline, strip_image_metadata};
use preview_pdf::{PdfDocument, RedactionRect, embed_rgba_image_on_page, extract_pages, read_pdf_metadata, redact_text_regions, scrub_pdf_metadata};
use preview_versions::VersionStore;

use crate::model3d::{Mesh3D, OrbitCamera, load_obj_mesh};
use crate::state::{DocumentKind, WidgetRect, detect_kind, widget_rect_to_pdf_rect};

enum ActiveDoc {
    None,
    Pdf {
        path: PathBuf,
        doc: PdfDocument,
        page: usize,
        scale: f64,
        dark_mode: bool,
        redact_mode: bool,
        pending_widget_rects: Vec<(usize, WidgetRect)>,
        active_drag: Option<WidgetRect>,
    },
    Image {
        path: Option<PathBuf>,
        base_rgba: Vec<u8>,
        texture: gdk4::Texture,
        width: u32,
        height: u32,
        exposure: f32,
        contrast: f32,
        saturation: f32,
        wand_active: bool,
        graph: EditGraph,
    },
    Model3D {
        path: PathBuf,
        mesh: Mesh3D,
        camera: OrbitCamera,
    },
}

struct ShellWidgets {
    window: adw::ApplicationWindow,
    stack: gtk::Stack,
    picture: gtk::Picture,
    redaction_area: gtk::DrawingArea,
    contact_flow: gtk::FlowBox,
    status_label: gtk::Label,
    metadata_label: gtk::Label,
    scrub_meta_btn: gtk::Button,
    page_label: gtk::Label,
    pdf_controls: gtk::Box,
    image_controls: gtk::Box,
    model_controls: gtk::Box,
    gl_area: gtk::GLArea,
    contact_btn: gtk::ToggleButton,
    redact_btn: gtk::ToggleButton,
    apply_redact_btn: gtk::Button,
    versions_list: gtk::ListBox,
    split_view: adw::OverlaySplitView,
}

pub fn build_ui(app: &adw::Application, initial_path: Option<PathBuf>) {
    let version_store = VersionStore::default_xdg().ok();
    let state = Rc::new(RefCell::new(ActiveDoc::None));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Preview")
        .default_width(1140)
        .default_height(780)
        .build();

    let header = adw::HeaderBar::new();

    let open_btn = gtk::Button::builder()
        .icon_name("document-open-symbolic")
        .tooltip_text("Open PDF or Image")
        .build();
    header.pack_start(&open_btn);

    let sidebar_toggle = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Toggle Versions & Inspector")
        .active(true)
        .build();
    header.pack_start(&sidebar_toggle);

    // PDF-specific toolbar controls
    let pdf_controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let contact_btn = gtk::ToggleButton::builder()
        .icon_name("view-grid-symbolic")
        .tooltip_text("Contact Sheet (Drag pages out to split)")
        .build();
    let prev_btn = gtk::Button::from_icon_name("go-previous-symbolic");
    let page_label = gtk::Label::new(Some("0 / 0"));
    let next_btn = gtk::Button::from_icon_name("go-next-symbolic");
    let zoom_out_btn = gtk::Button::from_icon_name("zoom-out-symbolic");
    let zoom_in_btn = gtk::Button::from_icon_name("zoom-in-symbolic");
    let dark_pdf_btn = gtk::ToggleButton::builder()
        .icon_name("weather-clear-night-symbolic")
        .tooltip_text("Dark Appearance for PDF")
        .build();
    let redact_btn = gtk::ToggleButton::builder()
        .icon_name("edit-select-symbolic")
        .tooltip_text("Draw Redaction Boxes")
        .build();
    let apply_redact_btn = gtk::Button::builder()
        .icon_name("document-save-symbolic")
        .tooltip_text("Snapshot & Apply Permanent Redactions")
        .sensitive(false)
        .build();

    pdf_controls.append(&contact_btn);
    pdf_controls.append(&prev_btn);
    pdf_controls.append(&page_label);
    pdf_controls.append(&next_btn);
    pdf_controls.append(&zoom_out_btn);
    pdf_controls.append(&zoom_in_btn);
    pdf_controls.append(&dark_pdf_btn);
    pdf_controls.append(&redact_btn);
    pdf_controls.append(&apply_redact_btn);
    pdf_controls.set_visible(false);
    header.pack_end(&pdf_controls);

    // Image-specific toolbar controls
    let image_controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let rotate_btn = gtk::Button::builder()
        .icon_name("object-rotate-right-symbolic")
        .tooltip_text("Rotate 90°")
        .build();
    let exposure_btn = gtk::Button::builder()
        .icon_name("display-brightness-symbolic")
        .tooltip_text("+0.5 EV Exposure")
        .build();
    let undo_btn = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Undo")
        .build();
    let save_btn = gtk::Button::builder()
        .icon_name("document-save-symbolic")
        .tooltip_text("Snapshot & Apply GEGL Edits")
        .build();
    image_controls.append(&rotate_btn);
    image_controls.append(&exposure_btn);
    let adjust_btn = gtk::MenuButton::builder()
        .icon_name("applications-graphics-symbolic")
        .tooltip_text("Live Color Adjustments")
        .build();
    let adjust_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    adjust_box.set_margin_top(8);
    adjust_box.set_margin_bottom(8);
    adjust_box.set_margin_start(8);
    adjust_box.set_margin_end(8);
    let exp_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, -2.0, 2.0, 0.1);
    exp_scale.set_value(0.0);
    exp_scale.set_width_request(180);
    let con_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.2, 2.0, 0.05);
    con_scale.set_value(1.0);
    let sat_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 2.0, 0.05);
    sat_scale.set_value(1.0);
    adjust_box.append(&gtk::Label::new(Some("Exposure (EV)")));
    adjust_box.append(&exp_scale);
    adjust_box.append(&gtk::Label::new(Some("Contrast")));
    adjust_box.append(&con_scale);
    adjust_box.append(&gtk::Label::new(Some("Saturation")));
    adjust_box.append(&sat_scale);
    let adjust_pop = gtk::Popover::builder().child(&adjust_box).build();
    adjust_btn.set_popover(Some(&adjust_pop));

    let wand_btn = gtk::ToggleButton::builder()
        .icon_name("color-select-symbolic")
        .tooltip_text("Magic Wand (Click color to erase)")
        .build();
    let bg_remove_btn = gtk::Button::builder()
        .icon_name("edit-cut-symbolic")
        .tooltip_text("Remove Background (Ephemeral ONNX Worker)")
        .build();
    image_controls.append(&adjust_btn);
    image_controls.append(&wand_btn);
    image_controls.append(&bg_remove_btn);
    image_controls.append(&undo_btn);
    image_controls.append(&save_btn);
    image_controls.set_visible(false);
    header.pack_end(&image_controls);

    // 3D viewport toolbar controls
    let model_controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let reset_cam_btn = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text("Reset 3D Camera")
        .build();
    let light_toggle_btn = gtk::ToggleButton::builder()
        .icon_name("weather-clear-symbolic")
        .tooltip_text("Toggle Shading")
        .active(true)
        .build();
    model_controls.append(&reset_cam_btn);
    model_controls.append(&light_toggle_btn);
    model_controls.set_visible(false);
    header.pack_end(&model_controls);

    // Canvas stack: empty state, overlaid page canvas, and PDF contact sheet
    let empty_page = adw::StatusPage::builder()
        .icon_name("image-x-generic-symbolic")
        .title("Open a PDF or Image")
        .description("Supports Poppler PDFs, Glycin sandboxed images, GEGL edits, and Btrfs snapshots.")
        .build();

    let picture = gtk::Picture::builder()
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();
    let redaction_area = gtk::DrawingArea::builder()
        .hexpand(true)
        .vexpand(true)
        .can_target(false)
        .build();

    let page_overlay = gtk::Overlay::new();
    page_overlay.set_child(Some(&picture));
    page_overlay.add_overlay(&redaction_area);

    let scroller = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&page_overlay)
        .build();

    let contact_flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .row_spacing(16)
        .column_spacing(16)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .homogeneous(true)
        .build();
    let contact_scroll = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&contact_flow)
        .build();

    let stack = gtk::Stack::new();
    stack.add_named(&empty_page, Some("empty"));
    stack.add_named(&scroller, Some("canvas"));
    stack.add_named(&contact_scroll, Some("contact_sheet"));

    // On-demand 3D GLArea viewport (only active in Model3D mode)
    let gl_area = gtk::GLArea::builder()
        .hexpand(true)
        .vexpand(true)
        .has_depth_buffer(true)
        .build();
    let model_overlay = gtk::DrawingArea::builder()
        .hexpand(true)
        .vexpand(true)
        .build();
    let model_box = gtk::Overlay::new();
    model_box.set_child(Some(&gl_area));
    model_box.add_overlay(&model_overlay);
    stack.add_named(&model_box, Some("model3d"));
    stack.set_visible_child_name("empty");

    // Inspector & Btrfs "Revert To" sidebar
    let sidebar_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    sidebar_box.set_margin_top(12);
    sidebar_box.set_margin_bottom(12);
    sidebar_box.set_margin_start(12);
    sidebar_box.set_margin_end(12);

    let status_label = gtk::Label::builder()
        .label("No document open")
        .wrap(true)
        .xalign(0.0)
        .build();
    let metadata_label = gtk::Label::builder()
        .label("Metadata: —")
        .wrap(true)
        .xalign(0.0)
        .build();
    let scrub_meta_btn = gtk::Button::builder()
        .label("Strip Metadata & GPS")
        .sensitive(false)
        .build();
    let versions_heading = gtk::Label::builder()
        .label("Version History (Btrfs Reflink)")
        .xalign(0.0)
        .build();
    versions_heading.add_css_class("heading");

    let versions_list = gtk::ListBox::new();
    versions_list.add_css_class("boxed-list");
    let versions_scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&versions_list)
        .build();

    sidebar_box.append(&status_label);
    sidebar_box.append(&metadata_label);
    sidebar_box.append(&scrub_meta_btn);
    sidebar_box.append(&versions_heading);
    sidebar_box.append(&versions_scroll);

    let split_view = adw::OverlaySplitView::builder()
        .sidebar(&sidebar_box)
        .content(&stack)
        .show_sidebar(true)
        .sidebar_position(gtk::PackType::End)
        .build();
    sidebar_toggle
        .bind_property("active", &split_view, "show-sidebar")
        .bidirectional()
        .sync_create()
        .build();

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&split_view));
    window.set_content(Some(&toolbar_view));

    let widgets = Rc::new(ShellWidgets {
        window: window.clone(),
        stack,
        picture,
        redaction_area: redaction_area.clone(),
        contact_flow,
        status_label,
        metadata_label: metadata_label.clone(),
        scrub_meta_btn: scrub_meta_btn.clone(),
        page_label,
        pdf_controls,
        image_controls,
        model_controls,
        gl_area: gl_area.clone(),
        contact_btn: contact_btn.clone(),
        redact_btn: redact_btn.clone(),
        apply_redact_btn: apply_redact_btn.clone(),
        versions_list,
        split_view,
    });

    // Draw pending & active redaction boxes over the PDF page
    {
        let state = state.clone();
        redaction_area.set_draw_func(move |_, cr, _, _| {
            let guard = state.borrow();
            if let ActiveDoc::Pdf {
                page,
                pending_widget_rects,
                active_drag,
                ..
            } = &*guard
            {
                for (p, r) in pending_widget_rects {
                    if p == page {
                        cr.set_source_rgba(0.1, 0.1, 0.1, 0.85);
                        cr.rectangle(r.x, r.y, r.width, r.height);
                        let _ = cr.fill();
                        cr.set_source_rgba(0.9, 0.2, 0.2, 0.95);
                        cr.set_line_width(1.5);
                        cr.rectangle(r.x, r.y, r.width, r.height);
                        let _ = cr.stroke();
                    }
                }
                if let Some(r) = active_drag {
                    cr.set_source_rgba(0.9, 0.2, 0.2, 0.25);
                    cr.rectangle(r.x, r.y, r.width, r.height);
                    let _ = cr.fill();
                    cr.set_source_rgba(0.9, 0.2, 0.2, 0.95);
                    cr.set_line_width(1.5);
                    cr.rectangle(r.x, r.y, r.width, r.height);
                    let _ = cr.stroke();
                }
            }
        });
    }

    // GestureDrag for drawing redaction rectangles
    {
        let drag = gtk::GestureDrag::new();
        let origin = Rc::new(RefCell::new((0.0_f64, 0.0_f64)));

        let origin_begin = origin.clone();
        let state_begin = state.clone();
        let area_begin = redaction_area.clone();
        drag.connect_drag_begin(move |_, x, y| {
            *origin_begin.borrow_mut() = (x, y);
            if let ActiveDoc::Pdf { active_drag, .. } = &mut *state_begin.borrow_mut() {
                *active_drag = Some(WidgetRect {
                    x,
                    y,
                    width: 0.0,
                    height: 0.0,
                });
                area_begin.queue_draw();
            }
        });

        let origin_upd = origin.clone();
        let state_upd = state.clone();
        let area_upd = redaction_area.clone();
        drag.connect_drag_update(move |_, dx, dy| {
            let (ox, oy) = *origin_upd.borrow();
            let rect = WidgetRect {
                x: ox.min(ox + dx),
                y: oy.min(oy + dy),
                width: dx.abs(),
                height: dy.abs(),
            };
            if let ActiveDoc::Pdf { active_drag, .. } = &mut *state_upd.borrow_mut() {
                *active_drag = Some(rect);
                area_upd.queue_draw();
            }
        });

        let origin_end = origin.clone();
        let state_end = state.clone();
        let widgets_end = widgets.clone();
        drag.connect_drag_end(move |_, dx, dy| {
            let (ox, oy) = *origin_end.borrow();
            let rect = WidgetRect {
                x: ox.min(ox + dx),
                y: oy.min(oy + dy),
                width: dx.abs(),
                height: dy.abs(),
            };
            let mut guard = state_end.borrow_mut();
            if let ActiveDoc::Pdf {
                page,
                pending_widget_rects,
                active_drag,
                ..
            } = &mut *guard
            {
                *active_drag = None;
                if rect.width >= 4.0 && rect.height >= 4.0 {
                    pending_widget_rects.push((*page, rect));
                }
                widgets_end
                    .apply_redact_btn
                    .set_sensitive(!pending_widget_rects.is_empty());
                widgets_end.redaction_area.queue_draw();
            }
        });

        redaction_area.add_controller(drag);
    }

    // Open file dialog
    {
        let state = state.clone();
        let widgets = widgets.clone();
        let store = version_store.clone();
        open_btn.connect_clicked(move |_| {
            let dialog = gtk::FileDialog::builder().title("Open Document").build();
            let state = state.clone();
            let widgets = widgets.clone();
            let store = store.clone();
            let window = widgets.window.clone();
            dialog.open(Some(&window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    open_document(path, &state, &widgets, store.as_ref());
                }
            });
        });
    }

    // Contact sheet toggle
    {
        let state = state.clone();
        let widgets = widgets.clone();
        contact_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                populate_contact_sheet(&state, &widgets);
                widgets.stack.set_visible_child_name("contact_sheet");
            } else {
                widgets.stack.set_visible_child_name("canvas");
            }
        });
    }

    // Redaction mode toggle
    {
        let state = state.clone();
        let widgets = widgets.clone();
        redact_btn.connect_toggled(move |btn| {
            let active = btn.is_active();
            widgets.redaction_area.set_can_target(active);
            if let ActiveDoc::Pdf { redact_mode, .. } = &mut *state.borrow_mut() {
                *redact_mode = active;
            }
        });
    }

    // Snapshot & Apply permanent text redactions via lopdf
    {
        let state = state.clone();
        let widgets = widgets.clone();
        let store = version_store.clone();
        apply_redact_btn.connect_clicked(move |_| {
            let w_w = f64::from(widgets.redaction_area.width());
            let w_h = f64::from(widgets.redaction_area.height());

            let (path, pdf_rects) = {
                let guard = state.borrow();
                let ActiveDoc::Pdf {
                    path,
                    doc,
                    pending_widget_rects,
                    ..
                } = &*guard
                else {
                    return;
                };
                let mut mapped: Vec<RedactionRect> = Vec::new();
                for &(page_idx, wrect) in pending_widget_rects {
                    if let Ok((pt_w, pt_h)) = doc.page_size(page_idx)
                        && let Some(r) =
                            widget_rect_to_pdf_rect(wrect, w_w, w_h, pt_w, pt_h, (page_idx + 1) as u32)
                    {
                        mapped.push(r);
                    }
                }
                (path.clone(), mapped)
            };

            if pdf_rects.is_empty() {
                return;
            }
            if let Some(s) = store.as_ref() {
                let _ = s.snapshot(&path);
            }
            match redact_text_regions(&path, &path, &pdf_rects) {
                Ok(count) => {
                    widgets.redact_btn.set_active(false);
                    widgets.apply_redact_btn.set_sensitive(false);
                    open_document(path, &state, &widgets, store.as_ref());
                    widgets.status_label.set_text(&format!(
                        "Redacted {count} text op(s) permanently"
                    ));
                }
                Err(err) => widgets.status_label.set_text(&err.to_string()),
            }
        });
    }

    // PDF navigation & dark-mode controls
    {
        let state = state.clone();
        let widgets = widgets.clone();
        prev_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Pdf { page, .. } = &mut *guard
                && *page > 0
            {
                *page -= 1;
            }
            refresh_pdf(&mut guard, &widgets);
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        next_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Pdf { doc, page, .. } = &mut *guard
                && *page + 1 < doc.page_count()
            {
                *page += 1;
            }
            refresh_pdf(&mut guard, &widgets);
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        zoom_in_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Pdf { scale, .. } = &mut *guard {
                *scale = (*scale * 1.25).min(6.0);
            }
            refresh_pdf(&mut guard, &widgets);
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        zoom_out_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Pdf { scale, .. } = &mut *guard {
                *scale = (*scale / 1.25).max(0.25);
            }
            refresh_pdf(&mut guard, &widgets);
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        dark_pdf_btn.connect_toggled(move |btn| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Pdf { dark_mode, .. } = &mut *guard {
                *dark_mode = btn.is_active();
            }
            refresh_pdf(&mut guard, &widgets);
        });
    }

    // Image edit graph controls + GEGL snapshot-then-save
    {
        let state = state.clone();
        let widgets = widgets.clone();
        rotate_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Image { graph, .. } = &mut *guard {
                graph.push(EditOp::Rotate90 { quarter_turns: 1 });
                widgets.status_label.set_text(&format!(
                    "Image mode • {} queued GEGL op(s)",
                    graph.ops().len()
                ));
            }
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        exposure_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Image { graph, .. } = &mut *guard {
                graph.push(EditOp::Exposure { ev: 0.5 });
                widgets.status_label.set_text(&format!(
                    "Image mode • {} queued GEGL op(s)",
                    graph.ops().len()
                ));
            }
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        undo_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Image { graph, .. } = &mut *guard {
                graph.undo();
                widgets.status_label.set_text(&format!(
                    "Image mode • {} queued GEGL op(s)",
                    graph.ops().len()
                ));
            }
        });
    }
    {
        let state = state.clone();
        let widgets = widgets.clone();
        let store = version_store.clone();
        save_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            if let ActiveDoc::Image { path: Some(path), graph, .. } = &mut *guard {
                if let Some(s) = store.as_ref() {
                    let _ = s.snapshot(path);
                }
                if let Err(err) = run_gegl_pipeline(graph, path, path) {
                    widgets.status_label.set_text(&format!("GEGL save failed: {err}"));
                } else {
                    graph.clear();
                    let p = path.clone();
                    drop(guard);
                    open_document(p, &state, &widgets, store.as_ref());
                }
            }
        });
    }

    // Scrub EXIF / GPS / PDF Info metadata after taking a Btrfs snapshot
    {
        let state = state.clone();
        let widgets = widgets.clone();
        let store = version_store.clone();
        scrub_meta_btn.connect_clicked(move |_| {
            let path = {
                let guard = state.borrow();
                match &*guard {
                    ActiveDoc::Pdf { path, .. } | ActiveDoc::Model3D { path, .. } | ActiveDoc::Image { path: Some(path), .. } => path.clone(),
                    ActiveDoc::Image { path: None, .. } | ActiveDoc::None => return,
                }
            };
            if let Some(s) = store.as_ref() {
                let _ = s.snapshot(&path);
            }
            let res = match detect_kind(&path) {
                Some(DocumentKind::Pdf) => scrub_pdf_metadata(&path, &path, true).map_err(|e| e.to_string()),
                Some(DocumentKind::Image) => strip_image_metadata(&path, &path).map(|_| ()).map_err(|e| e.to_string()),
                Some(DocumentKind::Model3D) | None => return,
            };
            match res {
                Ok(()) => open_document(path, &state, &widgets, store.as_ref()),
                Err(err) => widgets.status_label.set_text(&format!("Scrub failed: {err}")),
            }
        });
    }

    // On-demand ephemeral ONNX background removal
    {
        let state = state.clone();
        let widgets = widgets.clone();
        bg_remove_btn.connect_clicked(move |_| {
            let guard = state.borrow();
            let ActiveDoc::Image { texture, width, height, .. } = &*guard else {
                return;
            };
            let w = *width;
            let h = *height;
            let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
            texture.download(&mut rgba, (w as usize) * 4);
            drop(guard);

            let worker = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("preview-ml-worker")))
                .unwrap_or_else(|| PathBuf::from("preview-ml-worker"));
            let model = PathBuf::from(
                std::env::var("HOME").unwrap_or_default(),
            )
            .join(".local/share/fedora-preview/models/bg_remove.onnx");

            match run_ephemeral_cutout(&worker, &model, w, h, &rgba) {
                Ok(mask) => {
                    apply_alpha_mask(&mut rgba, &mask);
                    let tex = gdk4::MemoryTexture::new(
                        w as i32,
                        h as i32,
                        gdk4::MemoryFormat::R8g8b8a8,
                        &glib::Bytes::from_owned(rgba),
                        (w as usize) * 4,
                    );
                    widgets.picture.set_paintable(Some(&tex));
                    widgets.status_label.set_text("Background removed (worker exited)");
                }
                Err(err) => widgets.status_label.set_text(&err),
            }
        });
    }

    // Live GEGL color slider preview
    {
        let rebuild_preview = |guard: &mut ActiveDoc, widgets: &ShellWidgets| {
            if let ActiveDoc::Image {
                base_rgba,
                texture,
                width,
                height,
                exposure,
                contrast,
                saturation,
                graph,
                ..
            } = guard
            {
                let mut live = EditGraph::new();
                if (*exposure).abs() > 1e-3 {
                    live.push(EditOp::Exposure { ev: *exposure });
                }
                if (*contrast - 1.0).abs() > 1e-3 {
                    live.push(EditOp::Contrast { factor: *contrast });
                }
                if (*saturation - 1.0).abs() > 1e-3 {
                    live.push(EditOp::Saturation { factor: *saturation });
                }
                for op in graph.ops() {
                    live.push(op.clone());
                }
                let mut buf = base_rgba.clone();
                live.apply_color_ops_rgba8(&mut buf);
                let tex: gdk4::Texture = gdk4::MemoryTexture::new(
                    *width as i32,
                    *height as i32,
                    gdk4::MemoryFormat::R8g8b8a8,
                    &glib::Bytes::from_owned(buf),
                    (*width as usize) * 4,
                )
                .into();
                widgets.picture.set_paintable(Some(&tex));
                *texture = tex;
            }
        };

        let st_e = state.clone();
        let wg_e = widgets.clone();
        exp_scale.connect_value_changed(move |sc| {
            let mut guard = st_e.borrow_mut();
            if let ActiveDoc::Image { exposure, .. } = &mut *guard {
                *exposure = sc.value() as f32;
            }
            rebuild_preview(&mut guard, &wg_e);
        });

        let st_c = state.clone();
        let wg_c = widgets.clone();
        con_scale.connect_value_changed(move |sc| {
            let mut guard = st_c.borrow_mut();
            if let ActiveDoc::Image { contrast, .. } = &mut *guard {
                *contrast = sc.value() as f32;
            }
            rebuild_preview(&mut guard, &wg_c);
        });

        let st_s = state.clone();
        let wg_s = widgets.clone();
        sat_scale.connect_value_changed(move |sc| {
            let mut guard = st_s.borrow_mut();
            if let ActiveDoc::Image { saturation, .. } = &mut *guard {
                *saturation = sc.value() as f32;
            }
            rebuild_preview(&mut guard, &wg_s);
        });

        let st_w = state.clone();
        wand_btn.connect_toggled(move |btn| {
            if let ActiveDoc::Image { wand_active, .. } = &mut *st_w.borrow_mut() {
                *wand_active = btn.is_active();
            }
        });

        // Magic wand click on picture
        let wand_click = gtk::GestureClick::new();
        let st_wc = state.clone();
        let wg_wc = widgets.clone();
        wand_click.connect_released(move |_, _, x, y| {
            let mut guard = st_wc.borrow_mut();
            if let ActiveDoc::Image {
                base_rgba,
                texture,
                width,
                height,
                wand_active: true,
                ..
            } = &mut *guard
            {
                let ww = f64::from(wg_wc.picture.width()).max(1.0);
                let wh = f64::from(wg_wc.picture.height()).max(1.0);
                let px = ((x / ww) * f64::from(*width)).clamp(0.0, f64::from(*width - 1)) as u32;
                let py = ((y / wh) * f64::from(*height)).clamp(0.0, f64::from(*height - 1)) as u32;
                let erased = flood_fill_erase(base_rgba, *width, *height, px, py, 28);
                let tex: gdk4::Texture = gdk4::MemoryTexture::new(
                    *width as i32,
                    *height as i32,
                    gdk4::MemoryFormat::R8g8b8a8,
                    &glib::Bytes::from_owned(base_rgba.clone()),
                    (*width as usize) * 4,
                )
                .into();
                wg_wc.picture.set_paintable(Some(&tex));
                *texture = tex;
                wg_wc.status_label.set_text(&format!("Magic wand erased {erased} px"));
            }
        });
        widgets.picture.add_controller(wand_click);
    }

    // 3D viewport orbit drag & scroll zoom + fallback wireframe/shaded projection
    {
        let state = state.clone();
        let area = model_overlay.clone();
        let last_drag = Rc::new(RefCell::new((0.0_f64, 0.0_f64)));
        let drag = gtk::GestureDrag::new();
        let ld_b = last_drag.clone();
        drag.connect_drag_begin(move |_, _, _| {
            *ld_b.borrow_mut() = (0.0, 0.0);
        });
        let ld_u = last_drag.clone();
        let st_u = state.clone();
        let ar_u = area.clone();
        drag.connect_drag_update(move |_, dx, dy| {
            let (px, py) = *ld_u.borrow();
            let step_x = dx - px;
            let step_y = dy - py;
            *ld_u.borrow_mut() = (dx, dy);
            if let ActiveDoc::Model3D { camera, .. } = &mut *st_u.borrow_mut() {
                camera.orbit(step_x, step_y);
                ar_u.queue_draw();
            }
        });
        area.add_controller(drag);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let st_s = state.clone();
        let ar_s = area.clone();
        scroll.connect_scroll(move |_, _, dy| {
            if let ActiveDoc::Model3D { camera, .. } = &mut *st_s.borrow_mut() {
                camera.zoom(dy);
                ar_s.queue_draw();
            }
            glib::Propagation::Stop
        });
        area.add_controller(scroll);

        let st_d = state.clone();
        area.set_draw_func(move |_, cr, w, h| {
            let guard = st_d.borrow();
            let ActiveDoc::Model3D { mesh, camera, .. } = &*guard else {
                return;
            };
            cr.set_source_rgb(0.11, 0.11, 0.13);
            let _ = cr.paint();
            let wf = w as f32;
            let hf = h as f32;
            let aspect = wf / hf.max(1.0);
            cr.set_line_width(1.0);
            for tri in mesh.indices.chunks_exact(3) {
                let mut pts = [(0.0_f64, 0.0_f64); 3];
                for (k, &idx) in tri.iter().enumerate() {
                    let base = (idx as usize) * 3;
                    if base + 2 >= mesh.positions.len() {
                        continue;
                    }
                    let (nx, ny, _) = camera.project_point(
                        [mesh.positions[base], mesh.positions[base + 1], mesh.positions[base + 2]],
                        aspect,
                    );
                    pts[k] = (((nx + 1.0) * 0.5 * wf) as f64, ((1.0 - ny) * 0.5 * hf) as f64);
                }
                if camera.lit_shading {
                    cr.set_source_rgba(0.35, 0.65, 0.95, 0.18);
                    cr.move_to(pts[0].0, pts[0].1);
                    cr.line_to(pts[1].0, pts[1].1);
                    cr.line_to(pts[2].0, pts[2].1);
                    cr.close_path();
                    let _ = cr.fill_preserve();
                } else {
                    cr.move_to(pts[0].0, pts[0].1);
                    cr.line_to(pts[1].0, pts[1].1);
                    cr.line_to(pts[2].0, pts[2].1);
                    cr.close_path();
                }
                cr.set_source_rgba(0.6, 0.82, 1.0, 0.75);
                let _ = cr.stroke();
            }
        });

        let st_r = state.clone();
        let ar_r = area.clone();
        reset_cam_btn.connect_clicked(move |_| {
            if let ActiveDoc::Model3D { camera, .. } = &mut *st_r.borrow_mut() {
                *camera = OrbitCamera::default();
                ar_r.queue_draw();
            }
        });

        let st_l = state.clone();
        let ar_l = area.clone();
        light_toggle_btn.connect_toggled(move |btn| {
            if let ActiveDoc::Model3D { camera, .. } = &mut *st_l.borrow_mut() {
                camera.lit_shading = btn.is_active();
                ar_l.queue_draw();
            }
        });
    }

    // Ctrl+N (New from Clipboard) & Ctrl+V (Paste onto Image Collage)
    {
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_scope(gtk::ShortcutScope::Managed);

        let st_n = state.clone();
        let wg_n = widgets.clone();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>n"),
            Some(gtk::CallbackAction::new(move |_, _| {
                if let Some(display) = gdk4::Display::default() {
                    let clip = display.clipboard();
                    let st = st_n.clone();
                    let wg = wg_n.clone();
                    glib::MainContext::default().spawn_local(async move {
                        if let Ok(Some(tex)) = clip.read_texture_future().await {
                            let w = tex.width() as u32;
                            let h = tex.height() as u32;
                            wg.window.set_title(Some("Clipboard Image"));
                            wg.pdf_controls.set_visible(false);
                            wg.model_controls.set_visible(false);
                            wg.image_controls.set_visible(true);
                            wg.stack.set_visible_child_name("canvas");
                            wg.picture.set_paintable(Some(&tex));
                            wg.status_label.set_text(&format!("{w}×{h} • Clipboard"));
                            let mut base_rgba = vec![0u8; (w as usize) * (h as usize) * 4];
                            tex.download(&mut base_rgba, (w as usize) * 4);
                            *st.borrow_mut() = ActiveDoc::Image {
                                path: None,
                                base_rgba,
                                texture: tex,
                                width: w,
                                height: h,
                                exposure: 0.0,
                                contrast: 1.0,
                                saturation: 1.0,
                                wand_active: false,
                                graph: EditGraph::new(),
                            };
                        }
                    });
                }
                glib::Propagation::Stop
            })),
        ));

        let st_v = state.clone();
        let wg_v = widgets.clone();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>v"),
            Some(gtk::CallbackAction::new(move |_, _| {
                if let Some(display) = gdk4::Display::default() {
                    let clip = display.clipboard();
                    let st = st_v.clone();
                    let wg = wg_v.clone();
                    glib::MainContext::default().spawn_local(async move {
                        let Ok(Some(paste_tex)) = clip.read_texture_future().await else {
                            return;
                        };
                        let pw = paste_tex.width() as u32;
                        let ph = paste_tex.height() as u32;
                        let mut overlay = vec![0u8; (pw as usize) * (ph as usize) * 4];
                        paste_tex.download(&mut overlay, (pw as usize) * 4);

                        let mut pdf_target: Option<(PathBuf, u32, f32, f32)> = None;
                        {
                            let mut guard = st.borrow_mut();
                            if let ActiveDoc::Pdf { path, doc, page, .. } = &*guard {
                                if let Ok((pt_w, pt_h)) = doc.page_size(*page) {
                                    pdf_target = Some((path.clone(), (*page + 1) as u32, pt_w as f32, pt_h as f32));
                                }
                            }
                            if let ActiveDoc::Image {
                            texture,
                            width,
                            height,
                            ..
                        } = &mut *guard
                        {
                            let cw = *width;
                            let ch = *height;
                            let mut canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
                            texture.download(&mut canvas, (cw as usize) * 4);
                            let ox = ((cw as i32) - (pw as i32)) / 2;
                            let oy = ((ch as i32) - (ph as i32)) / 2;
                            composite_rgba(&mut canvas, cw, ch, &overlay, pw, ph, ox, oy);
                            let merged: gdk4::Texture = gdk4::MemoryTexture::new(
                                cw as i32,
                                ch as i32,
                                gdk4::MemoryFormat::R8g8b8a8,
                                &glib::Bytes::from_owned(canvas),
                                (cw as usize) * 4,
                            )
                            .into();
                            wg.picture.set_paintable(Some(&merged));
                            *texture = merged;
                            wg.status_label.set_text(&format!("Pasted {pw}×{ph} onto {cw}×{ch} collage"));
                            }
                        }
                        if let Some((pdf_path, page_num, pt_w, pt_h)) = pdf_target {
                            let draw_w = (pw as f32).min(pt_w * 0.5);
                            let draw_h = draw_w * (ph as f32 / (pw.max(1) as f32));
                            let px = (pt_w - draw_w) * 0.5;
                            let py = (pt_h - draw_h) * 0.5;
                            if embed_rgba_image_on_page(&pdf_path, &pdf_path, page_num, px, py, draw_w, draw_h, pw, ph, &overlay).is_ok() {
                                open_document(pdf_path, &st, &wg, None);
                            }
                        }
                    });
                }
                glib::Propagation::Stop
            })),
        ));

        window.add_controller(shortcuts);
    }

    if let Some(path) = initial_path {
        open_document(path, &state, &widgets, version_store.as_ref());
    }

    window.present();
}

fn populate_contact_sheet(state: &Rc<RefCell<ActiveDoc>>, widgets: &Rc<ShellWidgets>) {
    while let Some(child) = widgets.contact_flow.first_child() {
        widgets.contact_flow.remove(&child);
    }

    let (path, total, thumbs) = {
        let guard = state.borrow();
        let ActiveDoc::Pdf { path, doc, .. } = &*guard else {
            return;
        };
        let total = doc.page_count();
        let mut thumbs = Vec::with_capacity(total);
        for idx in 0..total {
            thumbs.push(doc.render_thumbnail(idx, 180).ok());
        }
        (path.clone(), total, thumbs)
    };

    for (idx, maybe_tex) in thumbs.into_iter().enumerate() {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let pic = gtk::Picture::builder()
            .width_request(140)
            .height_request(180)
            .content_fit(gtk::ContentFit::Contain)
            .build();
        if let Some(tex) = maybe_tex {
            pic.set_paintable(Some(&tex));
        }
        let lbl = gtk::Label::new(Some(&format!("Page {} / {total}", idx + 1)));
        card.append(&pic);
        card.append(&lbl);

        // Click to jump directly to this page in canvas view
        let click = gtk::GestureClick::new();
        let st_click = state.clone();
        let wg_click = widgets.clone();
        click.connect_released(move |_, _, _, _| {
            let mut guard = st_click.borrow_mut();
            if let ActiveDoc::Pdf { page, .. } = &mut *guard {
                *page = idx;
            }
            refresh_pdf(&mut guard, &wg_click);
            wg_click.contact_btn.set_active(false);
        });
        card.add_controller(click);

        // Drag-out to split a single page into a standalone PDF for Nautilus / apps
        let drag_src = gtk::DragSource::builder()
            .actions(gdk4::DragAction::COPY)
            .build();
        let src_path = path.clone();
        drag_src.connect_prepare(move |_, _, _| {
            let page_num = (idx + 1) as u32;
            let stem = src_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("page");
            let out_path = std::env::temp_dir().join(format!("{stem}-page-{page_num}.pdf"));
            if extract_pages(&src_path, &out_path, &[page_num]).is_ok() {
                let gfile = gio::File::for_path(&out_path);
                Some(gdk4::ContentProvider::for_value(&gfile.to_value()))
            } else {
                None
            }
        });
        card.add_controller(drag_src);

        widgets.contact_flow.insert(&card, -1);
    }
}

fn open_document(
    path: PathBuf,
    state: &Rc<RefCell<ActiveDoc>>,
    widgets: &Rc<ShellWidgets>,
    store: Option<&VersionStore>,
) {
    match detect_kind(&path) {
        Some(DocumentKind::Pdf) => match PdfDocument::open(&path, None) {
            Ok(doc) => {
                widgets.window.set_title(Some(
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Preview"),
                ));
                widgets.pdf_controls.set_visible(true);
                widgets.image_controls.set_visible(false);
                widgets.model_controls.set_visible(false);
                widgets.contact_btn.set_active(false);
                widgets.redact_btn.set_active(false);
                widgets.apply_redact_btn.set_sensitive(false);
                widgets.redaction_area.set_can_target(false);
                widgets.stack.set_visible_child_name("canvas");
                *state.borrow_mut() = ActiveDoc::Pdf {
                    path: path.clone(),
                    doc,
                    page: 0,
                    scale: 1.5,
                    dark_mode: false,
                    redact_mode: false,
                    pending_widget_rects: Vec::new(),
                    active_drag: None,
                };
                if let Ok(meta) = read_pdf_metadata(&path) {
                    widgets.metadata_label.set_text(&format!(
                        "Author: {} • Creator: {} • Annots: {} • XMP: {}",
                        meta.author.as_deref().unwrap_or("—"),
                        meta.creator.as_deref().unwrap_or("—"),
                        meta.annotation_count,
                        if meta.has_xmp_metadata { "Yes" } else { "No" }
                    ));
                    widgets.scrub_meta_btn.set_sensitive(true);
                }
                refresh_pdf(&mut state.borrow_mut(), widgets);
                refresh_versions(&path, state, widgets, store);
            }
            Err(err) => widgets.status_label.set_text(&err.to_string()),
        },
        Some(DocumentKind::Image) => {
            let state = state.clone();
            let widgets = widgets.clone();
            let store_owned = store.cloned();
            glib::MainContext::default().spawn_local(async move {
                match load_image(&path).await {
                    Ok(loaded) => {
                        widgets.window.set_title(Some(
                            path.file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Preview"),
                        ));
                        widgets.pdf_controls.set_visible(false);
                        widgets.model_controls.set_visible(false);
                        widgets.image_controls.set_visible(true);
                        widgets.redaction_area.set_can_target(false);
                        widgets.stack.set_visible_child_name("canvas");
                        widgets.picture.set_paintable(Some(&loaded.texture));
                        widgets.status_label.set_text(&format!(
                            "{}×{} • {}",
                            loaded.width, loaded.height, loaded.mime_type
                        ));
                        let mut base_rgba = vec![0u8; (loaded.width as usize) * (loaded.height as usize) * 4];
                        loaded.texture.download(&mut base_rgba, (loaded.width as usize) * 4);
                        *state.borrow_mut() = ActiveDoc::Image {
                            path: Some(path.clone()),
                            base_rgba,
                            texture: loaded.texture,
                            width: loaded.width,
                            height: loaded.height,
                            exposure: 0.0,
                            contrast: 1.0,
                            saturation: 1.0,
                            wand_active: false,
                            graph: EditGraph::new(),
                        };
                        if let Ok(meta) = inspect_image_metadata(&path) {
                            widgets.metadata_label.set_text(&format!(
                                "{} • EXIF: {} • GPS: {} • XMP: {} ({} B)",
                                meta.format,
                                if meta.has_exif { "Yes" } else { "No" },
                                if meta.has_gps { "PRESENT" } else { "No" },
                                if meta.has_xmp { "Yes" } else { "No" },
                                meta.metadata_bytes
                            ));
                            widgets.scrub_meta_btn.set_sensitive(meta.metadata_bytes > 0);
                        } else {
                            widgets.metadata_label.set_text("Metadata: —");
                            widgets.scrub_meta_btn.set_sensitive(false);
                        }
                        refresh_versions(&path, &state, &widgets, store_owned.as_ref());
                    }
                    Err(err) => widgets.status_label.set_text(&err.to_string()),
                }
            });
        }
        Some(DocumentKind::Model3D) => match load_obj_mesh(&path) {
            Ok(mesh) => {
                let verts = mesh.positions.len() / 3;
                let tris = mesh.indices.len() / 3;
                widgets.window.set_title(Some(
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("3D Model"),
                ));
                widgets.pdf_controls.set_visible(false);
                widgets.image_controls.set_visible(false);
                widgets.model_controls.set_visible(true);
                widgets.stack.set_visible_child_name("model3d");
                widgets.status_label.set_text(&format!("3D Model • {verts} vertices • {tris} tris"));
                widgets.metadata_label.set_text("Drag to orbit • Scroll to zoom");
                widgets.scrub_meta_btn.set_sensitive(false);
                *state.borrow_mut() = ActiveDoc::Model3D {
                    path: path.clone(),
                    mesh,
                    camera: OrbitCamera::default(),
                };
                refresh_versions(&path, state, widgets, store);
            }
            Err(err) => widgets.status_label.set_text(&err),
        },
        None => widgets.status_label.set_text("Unsupported file type"),
    }
}

fn refresh_pdf(doc_state: &mut ActiveDoc, widgets: &ShellWidgets) {
    if let ActiveDoc::Pdf {
        doc,
        page,
        scale,
        dark_mode,
        ..
    } = doc_state
    {
        let total = doc.page_count();
        match doc.render_page(*page, *scale, *dark_mode) {
            Ok(tex) => {
                widgets.picture.set_paintable(Some(&tex));
                widgets
                    .page_label
                    .set_text(&format!("{} / {}", *page + 1, total));
                widgets.status_label.set_text(&format!(
                    "PDF • {total} pages • {:.1} MiB cached",
                    doc.cached_bytes() as f64 / (1024.0 * 1024.0)
                ));
                widgets.redaction_area.queue_draw();
            }
            Err(err) => widgets.status_label.set_text(&err.to_string()),
        }
    }
}

fn refresh_versions(
    path: &PathBuf,
    state: &Rc<RefCell<ActiveDoc>>,
    widgets: &Rc<ShellWidgets>,
    store: Option<&VersionStore>,
) {
    while let Some(child) = widgets.versions_list.first_child() {
        widgets.versions_list.remove(&child);
    }
    let Some(store) = store else {
        return;
    };
    let Ok(snaps) = store.list(path) else {
        return;
    };
    if snaps.is_empty() {
        let row = adw::ActionRow::builder()
            .title("No snapshots yet")
            .subtitle("Created automatically before edits")
            .build();
        widgets.versions_list.append(&row);
        return;
    }

    for snap in snaps {
        let row = adw::ActionRow::builder()
            .title(&snap.id)
            .subtitle(&format!("{} bytes", snap.size_bytes))
            .build();
        let restore_btn = gtk::Button::builder()
            .label("Restore")
            .valign(gtk::Align::Center)
            .build();

        let p = path.clone();
        let id = snap.id.clone();
        let s = store.clone();
        let st = state.clone();
        let wg = widgets.clone();
        restore_btn.connect_clicked(move |_| {
            if s.restore(&p, &id).is_ok() {
                open_document(p.clone(), &st, &wg, Some(&s));
            }
        });
        row.add_suffix(&restore_btn);
        widgets.versions_list.append(&row);
    }
    widgets.split_view.set_show_sidebar(true);
}
