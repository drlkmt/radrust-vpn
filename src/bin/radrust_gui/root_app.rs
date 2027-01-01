// Non-Windows startup wrapper: the Windows mandatory self-update gate is
// intentionally absent here; updates are delivered by the OS package or the
// release page until a native platform updater exists.

struct RootApp {
    main: Option<RadRustApp>,
    failed: bool,
}

impl RootApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        match GuiBackend::start() {
            Ok(backend) => Self {
                main: Some(RadRustApp::from_context(&cc.egui_ctx, backend)),
                failed: false,
            },
            Err(err) => {
                show_startup_error(&format!("Не удалось запустить RadRust VPN:\n{err:#}"));
                Self {
                    main: None,
                    failed: true,
                }
            }
        }
    }
}

impl eframe::App for RootApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(main) = self.main.as_mut() {
            main.update(ctx, frame);
        } else if self.failed {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
