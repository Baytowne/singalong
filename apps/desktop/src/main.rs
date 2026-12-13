#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use singalong_core::{
    AudioEngine, DeviceInventory, EngineStatus, MeterSnapshot, PresetId, VocalParams,
};
use tauri::State;

struct AppState {
    engine: AudioEngine,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapState {
    devices: DeviceInventory,
    status: EngineStatus,
    params: VocalParams,
}

#[tauri::command]
fn get_bootstrap(state: State<'_, AppState>) -> Result<BootstrapState, String> {
    let devices = state.engine.list_devices().map_err(|e| e.to_string())?;
    let status = state.engine.status();
    let params = state.engine.get_params();
    Ok(BootstrapState {
        devices,
        status,
        params,
    })
}

#[tauri::command]
fn list_devices(state: State<'_, AppState>) -> Result<DeviceInventory, String> {
    state.engine.list_devices().map_err(|e| e.to_string())
}

#[tauri::command]
fn start_monitoring(
    input_device: Option<String>,
    output_device: Option<String>,
    state: State<'_, AppState>,
) -> Result<EngineStatus, String> {
    state
        .engine
        .start(input_device, output_device)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn stop_monitoring(state: State<'_, AppState>) -> EngineStatus {
    state.engine.stop()
}

#[tauri::command]
fn update_params(params: VocalParams, state: State<'_, AppState>) -> VocalParams {
    state.engine.set_params(params)
}

#[tauri::command]
fn apply_preset(preset: PresetId, state: State<'_, AppState>) -> VocalParams {
    let next = VocalParams::for_preset(preset);
    state.engine.set_params(next)
}

#[tauri::command]
fn get_meters(state: State<'_, AppState>) -> MeterSnapshot {
    state.engine.meter_snapshot()
}

#[tauri::command]
fn get_status(state: State<'_, AppState>) -> EngineStatus {
    state.engine.status()
}

fn main() {
    tauri::Builder::default()
        .manage(AppState {
            engine: AudioEngine::new(),
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            list_devices,
            start_monitoring,
            stop_monitoring,
            update_params,
            apply_preset,
            get_meters,
            get_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Singalong");
}
