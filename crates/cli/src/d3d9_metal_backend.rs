// SPDX-License-Identifier: GPL-3.0-or-later

//! Hosted guest D3D9 backend installation.
use std::sync::Arc;
use xenora_loader::{ServicesState, services::d3d9};
use xenora_metal::{NativeCompute, d3d9 as metal};

pub fn install(state: &ServicesState, gpu: Arc<NativeCompute>) {
    d3d9::set_backend(state, move |scene| {
        metal::render(&gpu, scene).map_err(|error| error.to_string())
    });
}
