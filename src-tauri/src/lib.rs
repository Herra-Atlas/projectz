mod ai;
mod api;
mod app_paths;
mod audio;
mod child;
/// Terminal interface entry point (`projectz` console binary).
pub mod cli;
mod commands;
mod database;
mod documents;
mod downloads;
mod endpoint;
mod engine_updates;
mod jobs;
mod keybinds;
mod mcp;
mod messaging;
mod network;
mod panel;
mod self_update;
mod skills;
mod system;
mod taste;
mod websearch;
mod webview_settings;
mod window;

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, RunEvent,
};
use tracing_subscriber::EnvFilter;

/// The tray's jobs item, held in app state.
///
/// Kept here so anything that pauses or resumes the scheduler can bring the menu
/// up to date, not only a click on the menu itself: the Jobs screen's own Pause all
/// and the tray are two doors into one switch, and a menu that only knows about its
/// own door tells the user the wrong thing.
#[derive(Clone)]
pub struct JobsToggle(pub CheckMenuItem<tauri::Wry>);

/// Puts the scheduler's paused state on the tray item.
pub fn sync_jobs_toggle(app: &tauri::AppHandle, paused: bool) {
    let Some(item) = app.try_state::<JobsToggle>() else {
        return;
    };
    let _ = item.0.set_checked(!paused);
    let _ = item.0.set_text(if paused {
        "Jobs paused"
    } else {
        "Jobs running"
    });
}

/// Brings the main window up and in front.
///
/// Shared by the tray's Show item and by double-clicking the icon, so both arrive
/// the same way -- a window minimised from the taskbar comes back rather than being
/// shown while still minimised.
fn show_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Init logging — visible in `npm run tauri dev` terminal
    //
    // **The layer is what makes a certificate failure visible.** `rustls-acme`
    // reports an order's progress and its refusals through the `log` crate, and this
    // app's subscriber is `tracing`. Without the bridge every reason a certificate
    // was refused -- a name that does not resolve, a port that is closed, a rate
    // limit -- went to a logger that does not exist, and the only thing left to see
    // was a browser's ERR_SSL_PROTOCOL_ERROR.
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("projectz=debug,info"));
    {
        use tracing_subscriber::layer::SubscriberExt as _;
        use tracing_subscriber::util::SubscriberInitExt as _;
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(true)
                    .with_writer(std::io::stderr),
            )
            .with(crate::endpoint::tls::ErrorLayer)
            .try_init();
    }
    // And the `log` facade itself has to reach `tracing`, or the ACME client's own
    // records never become tracing events for the layer above to see.
    let _ = tracing_log::LogTracer::init();
    tracing::info!("Rust logging initialized");

    // A panic is logged rather than left to the default hook, because the interesting
    // one is now *caught* where it happens (the tool loop) and the app carries on --
    // so stderr is the only place the reason survives to be looked at. The default
    // hook would also print, but without the timestamp or the level the rest of the
    // log carries, which is what makes it findable after the fact.
    std::panic::set_hook(Box::new(|info| {
        tracing::error!("panic: {info}");
    }));

    tauri::Builder::default()
        // First, deliberately. The plugin holds a per-app lock, so a second launch
        // exits at once and lands here instead of opening a rival window; on
        // Windows it must be registered before any other plugin to take the lock
        // early enough to matter. Arriving is a request to see the window that is
        // open already, so it comes up the same way the tray's Show item brings it.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // Registered from `keybinds.rs` against the stored shortcut, and the
        // press is emitted as an event rather than acted on here: the composer
        // owns the microphone, this owns the key.
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| keybinds::on_shortcut(app, event.state))
                .build(),
        )
        .setup(|app| {
            let app_data_dir = app.path().app_data_dir()?;
            let engine_dir = app_data_dir.join("engines");
            std::fs::create_dir_all(&engine_dir)?;
            std::fs::create_dir_all(&app_data_dir)?;
            let database = std::sync::Arc::new(
                database::Database::open(app_data_dir.join("projectz.sqlite3"))
                    .map_err(std::io::Error::other)?,
            );
            app.manage(std::sync::Arc::clone(&database));
            // The network policy has to be live before anything can build an
            // HTTP client, which includes the provider refresh the frontend
            // triggers during startup. Reading it here (rather than waiting for
            // the Tor settings page) is what makes a saved policy effective from
            // the first request after launch.
            let tor_settings = network::settings::load(&database);
            // The Tor traffic sampler persists minute buckets into the same
            // database; attach the handle before any process can start.
            network::traffic::attach(std::sync::Arc::clone(&database));
            if tor_settings.enabled && network::tor::is_installed() {
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = network::tor::start().await {
                        tracing::warn!("Tor did not start: {error}");
                    }
                });
            }
            // A wake word that was listening when the app closed is listening
            // when it opens: the switch is a setting, and a setting that has to
            // be re-armed by hand every launch reads as broken.
            #[cfg(windows)]
            {
                let wake_database = std::sync::Arc::clone(&database);
                let wake_app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if crate::audio::wake::settings(&wake_database).enabled {
                        if let Err(message) = crate::audio::wake::start(&wake_app, wake_database).await
                        {
                            eprintln!("wake: {message}");
                        }
                    }
                });
            }
            // Downloads live for the life of the app: the list is the work in
            // flight, not a stored record.
            app.manage(std::sync::Arc::new(downloads::jobs::Jobs::new()));
            let runtime = ai::runtime::AiRuntime::new_with_database(
                engine_dir,
                std::sync::Arc::clone(&database),
            );
            // Before the window exists, so the first reply a user sends already
            // resolves against the folder they picked last time rather than the
            // app's launch directory.
            runtime.restore_workspace();
            // Started before the runtime is managed, so the scheduler task holds
            // its own clone of it rather than reaching back into app state: a run
            // it starts needs the runtime while a command may be using the same
            // entry, and a clone is what keeps those two from borrowing one.
            let scheduler = jobs::Scheduler::start(app.handle().clone(), runtime.clone());
            // The learner. Its cache is primed here and refreshed again once the
            // database has been migrated by `database_initialize`, because setup
            // runs before the frontend asks for that.
            let taste = taste::Taste::new(std::sync::Arc::clone(&database));
            app.manage(taste.clone());
            taste.start(app.handle().clone(), runtime.clone());
            // The messaging hub. Every channel's loop parks itself while its
            // switch is off, so starting it here costs nothing until the user
            // configures a token -- and a later save wakes it without a restart,
            // which is why the hub is managed rather than owned by the loop.
            let messaging = messaging::Messaging::new(
                app.handle().clone(),
                runtime.clone(),
                std::sync::Arc::clone(&database),
            );
            app.manage(std::sync::Arc::clone(&messaging));
            messaging.start();
            // The custom endpoint, and the OpenAI-compatible API mounted on it.
            //
            // **The endpoint owns the socket; the API supplies routes.** Installed in
            // that order because the API's `mount` asks the endpoint to open the door,
            // and an order that opened it first would serve nothing for the moment
            // between the two.
            let endpoint = endpoint::Endpoint::new(
                app.handle().clone(),
                std::sync::Arc::clone(&database),
            );
            endpoint::install(&endpoint);
            app.manage(std::sync::Arc::clone(&endpoint));
            let api = api::Api::new(
                app.handle().clone(),
                runtime.clone(),
                std::sync::Arc::clone(&database),
            );
            app.manage(std::sync::Arc::clone(&api));
            // Mounted before either loop starts, and before the window exists: a
            // client that is already configured may call the moment the socket comes
            // up, and a route table installed a frame later would answer 404 for a
            // path that exists.
            api.mount();
            endpoint.start();
            // The Files panel's watcher. It points itself at whatever folder the
            // tools are working in, and re-checks each turn of its loop, so a
            // workspace opened after setup is picked up without a hook here.
            panel::watch::start(app.handle().clone());
            app.manage(runtime);
            app.manage(scheduler);
            // Reaches the configured MCP servers once, in the background. Not
            // awaited: a server is a process that takes a moment to answer, and
            // the window should not open a second late for a tool list nobody has
            // asked to see yet.
            {
                let database = std::sync::Arc::clone(&database);
                tauri::async_runtime::spawn(async move {
                    mcp::manager::refresh(&database).await;
                });
            }
            // The panel browser's history, installed before anything can ask for
            // a browser so the first `panel_browser_open` finds live state rather
            // than reporting a page it then forgets.
            panel::browser::install(app.handle());

            let show = MenuItem::with_id(app, "show", "Show ProjectZ", true, None::<&str>)?;
            // A check item that states the situation rather than the action: the
            // label reads "Jobs running" or "Jobs paused", the tick shows which,
            // and clicking flips it. An item labelled with what it *does* leaves
            // the reader to work out what is true now.
            let jobs_item =
                CheckMenuItem::with_id(app, "jobs", "Jobs running", true, true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &show,
                    &PredefinedMenuItem::separator(app)?,
                    &jobs_item,
                    &PredefinedMenuItem::separator(app)?,
                    &quit,
                ],
            )?;
            let tray = TrayIconBuilder::new().menu(&menu);
            let tray = if let Some(icon) = app.default_window_icon() {
                tray.icon(icon.clone())
            } else {
                tray
            };
            // The menu is on the right button and the left one opens the window, the
            // way a tray icon is normally read. Left click opening the menu as well
            // would mean a double click never reaches the window at all: the first
            // click would raise a menu over it.
            let jobs_toggle = jobs_item.clone();
            app.manage(JobsToggle(jobs_toggle.clone()));
            let tray = tray.show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "show" => show_main(app),
                    "jobs" => {
                        let Some(scheduler) = app.try_state::<jobs::Scheduler>() else {
                            return;
                        };
                        let pause = !scheduler.is_paused();
                        scheduler.set_paused(pause);
                        sync_jobs_toggle(app, pause);
                        // The Jobs screen reads its state from the database, so it
                        // needs telling that the switch moved -- and this is the same
                        // event a run emits, which it already listens for.
                        let _ = app.emit(
                            "job-event",
                            serde_json::json!({ "status": "paused", "paused": pause }),
                        );
                    }
                    "quit" => {
                        if let Some(runtime) = app.try_state::<ai::runtime::AiRuntime>() {
                            runtime.local_models().unload();
                            runtime.strata().quit();
                        }
                        // The tray's Quit bypasses `CloseRequested`, so the
                        // window's own close handler never runs. Writing here
                        // is what stops a tray-quit from losing the geometry.
                        if let Some(database) =
                            app.try_state::<std::sync::Arc<database::Database>>()
                        {
                            window::persist_on_exit(app, database.inner());
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                })
                .build(app);
            // A desktop with no tray host (for example a Linux session without an
            // AppIndicator/StatusNotifier watcher) must still open its window rather
            // than fail startup over an icon that cannot be shown.
            if let Err(error) = tray {
                tracing::warn!("Tray icon is unavailable: {error}");
            }

            if let Some(window) = app.get_webview_window("main") {
                // The engine's own find bar and right-click menu off, before
                // anything can use them. Both belong to the browser rather than to
                // this app: the app has its own find (`src/features/find/`) and
                // draws its own menus, and a right-click where nothing has drawn
                // one should do nothing rather than offer Reload and Print. Never
                // fatal: an old runtime keeps the engine's behaviour and the
                // frontend's still works beside it.
                webview_settings::apply(&window);
                // Geometry first, while the window is still hidden: it has never
                // been painted, so the user sees it arrive once, already in the
                // right place, instead of at the configured default and then
                // jumping. `restore` always ends in `show()`, so a window it
                // cannot work out for still opens rather than staying invisible.
                window::restore(&window, &database);
                // Then start tracking moves and resizes. Installed after the
                // restore so the geometry we just applied is not immediately
                // written back as though the user had chosen it.
                window::attach(&window, std::sync::Arc::clone(&database));
            }
            // Last: the database is managed and the window is up, so the OS has
            // something to attach the accelerator to.
            keybinds::restore(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            keybinds::keybinds_get,
            keybinds::keybinds_set,
            commands::ai_chat,
            commands::ai_cancel_chat,
            ai::subagent::commands::ai_subagent_send,
            commands::ai_compact_session,
            commands::ai_tool_history_messages,
            commands::ai_set_run_permission,
            commands::ai_skip_local_reasoning,
            commands::ai_answer_approval,
            commands::ai_answer_question,
            commands::ai_generate_title,
            commands::messaging_status,
            commands::messaging_save_settings,
            commands::messaging_set_enabled,
            commands::messaging_save_channel,
            commands::api_status,
            commands::api_save,
            commands::endpoint_status,
            commands::endpoint_save,
            commands::taste_status,
            commands::taste_save_settings,
            commands::taste_run_now,
            commands::taste_runs,
            commands::taste_update_item,
            commands::taste_delete_item,
            commands::skills_list,
            commands::skills_get,
            commands::skills_create,
            commands::skills_update,
            commands::skills_delete,
            commands::skills_write_file,
            commands::skills_read_file,
            commands::skills_delete_file,
            commands::skills_folder,
            commands::skills_install,
            commands::skills_discover,
            commands::skills_install_selected,
            commands::job_list,
            commands::job_create,
            commands::job_update,
            commands::job_delete,
            commands::job_set_enabled,
            commands::job_runs,
            commands::job_run_now,
            commands::job_scheduler_status,
            commands::job_scheduler_pause,
            commands::job_machine_totals,
            commands::database_initialize,
            commands::database_list_sessions,
            commands::database_list_session_headers,
            commands::database_list_subagents,
            commands::ai_running_subagents,
            commands::database_list_session_messages,
            commands::database_read_session,
            commands::database_save_session,
            commands::database_delete_session,
            commands::database_clear_sessions,
            commands::database_get_setting,
            commands::database_set_setting,
            commands::host_access_get,
            commands::host_access_save,
            commands::set_window_theme,
            commands::database_tables,
            commands::database_table_rows,
            commands::database_usage_report,
            commands::ai_prompt_breakdown,
            commands::workspaces_list,
            commands::workspace_open,
            commands::workspace_select,
            commands::workspace_close,
            commands::mcp_servers,
            commands::mcp_refresh,
            commands::mcp_save,
            commands::mcp_delete,
            commands::read_chat_attachment,
            commands::read_message_attachment,
            commands::extract_document_attachment,
            commands::ai_list_endpoints,
            commands::provider_favicon,
            commands::mcp_favicon,
            commands::ai_add_endpoint,
            commands::ai_update_endpoint,
            commands::ai_test_endpoint,
            commands::ai_model_capabilities,
            commands::ai_model_modality_set,
            commands::ai_set_model_enabled,
            commands::ai_provider_capabilities,
            commands::ai_remove_endpoint,
            commands::local_engines_list,
            commands::local_engines_install,
            commands::local_engines_uninstall,
            commands::local_engines_custom_install,
            commands::local_model_engine_set,
            commands::local_models_list,
            commands::local_model_name_history,
            commands::local_models_add,
            commands::local_models_add_many,
            commands::local_models_remove,
            commands::local_model_select,
            commands::local_runtime_settings,
            commands::local_runtime_estimate,
            commands::local_device_memory,
            commands::local_kv_quantisations,
            commands::local_path_exists,
            commands::local_runtime_settings_save,
            commands::local_runtime_arguments,
            commands::local_model_status,
            commands::local_model_logs,
            commands::local_model_load,
            commands::local_model_unload,
            // The second local runtime. Each command is explicit: nothing here
            // runs at startup, and a server this app did not start is never
            // stopped by any of them.
            ai::local::strata::commands::strata_status,
            ai::local::strata::commands::strata_models,
            ai::local::strata::commands::strata_model_add,
            ai::local::strata::commands::strata_model_remove,
            ai::local::strata::commands::strata_model_select,
            ai::local::strata::commands::strata_model_rename,
            ai::local::strata::commands::strata_settings,
            ai::local::strata::commands::strata_settings_save,
            ai::local::strata::commands::strata_launch,
            ai::local::strata::commands::strata_stop,
            ai::local::strata::commands::strata_logs,
            ai::local::strata::commands::strata_install_status,
            ai::local::strata::commands::strata_install,
            ai::local::strata::commands::strata_restart_app,
            ai::local::strata::commands::strata_update_check,
            ai::local::strata::commands::strata_update,
            ai::local::strata::commands::strata_model_files,
            panel::fs::panel_fs_list,
            panel::fs::panel_search_paths,
            panel::fs::panel_read_preview,
            panel::fs::panel_read_bytes,
            panel::fs::panel_sheet_grid,
            panel::fs::panel_write_file,
            panel::fs::panel_create_file,
            panel::fs::panel_create_folder,
            panel::fs::panel_move_file,
            panel::fs::panel_rename_file,
            panel::fs::panel_delete_file,
            panel::fs::panel_delete_paths,
            panel::fs::panel_move_paths,
            panel::fs::panel_absolute_path,
            panel::fs::panel_reveal_path,
            panel::fs::panel_import_paths,
            panel::terminal::panel_terminal_run,
            panel::browser::panel_browser_navigate,
            panel::browser::panel_browser_open_tab,
            panel::browser::panel_browser_select_tab,
            panel::browser::panel_browser_close_tab,
            panel::browser::panel_browser_set_bounds,
            panel::browser::panel_browser_set_visible,
            panel::browser::panel_browser_reload,
            panel::browser::panel_browser_back,
            panel::browser::panel_browser_forward,
            panel::browser::panel_browser_close,
            downloads::commands::downloads_search,
            downloads::commands::downloads_start,
            downloads::commands::downloads_jobs,
            downloads::commands::downloads_pause,
            downloads::commands::downloads_resume,
            downloads::commands::downloads_stop,
            downloads::commands::downloads_installed,
            system::system_info,
            system::system_clear,
            system::system_clear_models,
            system::system_clear_engines,
            system::system_clear_sessions,
            system::system_forget_taste,
            self_update::system_update_check,
            self_update::system_update_install,
            audio::tts::commands::tts_voice,
            audio::tts::commands::tts_voices,
            audio::tts::commands::tts_settings,
            audio::tts::commands::tts_select_voice,
            audio::tts::commands::tts_speed,
            audio::tts::commands::tts_set_speed,
            audio::tts::commands::tts_set_skip_code,
            audio::tts::commands::tts_set_skip_markdown,
            audio::tts::commands::tts_set_auto_speak,
            audio::tts::commands::tts_set_auto_speak_only_loaded,
            audio::tts::commands::tts_set_smart_speak,
            audio::tts::commands::tts_set_stream_speech,
            audio::tts::commands::tts_clean,
            audio::tts::commands::tts_voice_warm,
            audio::tts::commands::tts_remove_voice,
            audio::tts::commands::tts_remove_audio_voice,
            audio::tts::commands::tts_speak,
            audio::speech::commands::speech_model_status,
            audio::speech::commands::speech_model_logs,
            audio::speech::commands::speech_model_stop,
            audio::stt::commands::stt_status,
            audio::stt::commands::stt_install,
            audio::stt::commands::stt_models,
            audio::stt::commands::stt_settings,
            audio::stt::commands::stt_inputs,
            audio::stt::commands::stt_select_input,
            audio::stt::commands::stt_select_model,
            audio::stt::commands::stt_set_keep_loaded,
            audio::stt::commands::stt_set_auto_send,
            audio::stt::commands::stt_set_silence,
            audio::stt::commands::stt_remove_model,
            audio::stt::commands::stt_model_language,
            audio::stt::commands::stt_set_language,
            audio::stt::commands::stt_recording_start,
            audio::stt::commands::stt_recording_stop,
            audio::voice::commands::voice_status,
            audio::voice::commands::voice_set_enabled,
            audio::voice::commands::voice_set_threshold,
            audio::voice::commands::voice_enroll_clip,
            audio::voice::commands::voice_enroll_finish,
            audio::voice::commands::voice_enroll_cancel,
            audio::voice::commands::voice_delete,
            audio::wake::commands::wake_status,
            audio::wake::commands::wake_set_enabled,
            audio::wake::commands::wake_select_model,
            audio::wake::commands::wake_set_threshold,
            audio::wake::commands::wake_add_model,
            audio::wake::commands::wake_remove_model,
            audio::wake::commands::wake_logs,
            audio::audiocpp::commands::audio_status,
            audio::audiocpp::commands::audio_model_hint,
            audio::audiocpp::commands::audio_start,
            audio::audiocpp::commands::audio_stop,
            audio::audiocpp::commands::audio_logs,
            audio::audiocpp::commands::audio_models,
            audio::audiocpp::commands::audio_model_spec,
            audio::audiocpp::commands::audio_model_save_options,
            audio::engines::commands::audio_engines,
            audio::engines::commands::audio_engines_builtin,
            audio::engines::commands::audio_engines_install,
            audio::engines::commands::audio_engine_update,
            audio::engines::commands::audio_builtin_install,
            network::commands::tor_status,
            network::commands::tor_save,
            network::commands::tor_install,
            network::commands::tor_usage_report,
            engine_updates::engine_update_check,
            audio::engines::commands::audio_builtin_uninstall,
        ])
        .build(tauri::generate_context!())
        .expect("error while building application")
        .run(|app, event| {
            if matches!(event, RunEvent::Exit) {
                if let Some(runtime) = app.try_state::<ai::runtime::AiRuntime>() {
                    runtime.local_models().unload();
                    // Strata: a launch this app started is stopped with its own
                    // `launch --stop` and swept by `runtime cleanup`, so no
                    // engine or Python control process is left holding RAM. A
                    // server the user started in Strata's app is never touched.
                    runtime.strata().quit();
                }
                // The audio.cpp server dies with the app, the way the
                // llama-server does -- an explicit stop, because the held
                // child's `kill_on_drop` only runs when its task's state is
                // dropped, and the static that holds it outlives run loop.
                tauri::async_runtime::block_on(audio::audiocpp::stop_all(app));
                // The resident recognition engine holds a model in memory, so it
                // is stopped the same way: a static is never dropped, and a child
                // left behind would keep both the port and the weights.
                audio::stt::resident::stop();
                // Tor is a static-held child like the audio servers: its
                // `kill_on_drop` never runs for a static, so stop it explicitly
                // rather than leave a relay process behind after quit.
                tauri::async_runtime::block_on(network::tor::stop());
                // A final write for every exit path that reaches here without
                // passing through the tray menu -- a normal quit, or a window
                // closed by the OS at session end.
                if let Some(database) = app.try_state::<std::sync::Arc<database::Database>>() {
                    window::persist_on_exit(app, database.inner());
                }
            }
        });
}
