//! Requests on winit's own Wayland connection, for what winit does not
//! offer: the window blur (see `blur`) and raising a window.
//!
//! winit's focus request does nothing on Wayland: a window may only come to
//! the front with an xdg-activation token from the click that asked for it.
//! The panel applet gets one for its "Open Orbit Tape" and passes it in the
//! show request; [`activate`] hands it to the compositor.

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

/// winit's Wayland connection and the window's surface.
pub fn connection_and_surface(
    window: &dyn iced::window::Window,
) -> Result<(Connection, WlSurface), String> {
    let display = window.display_handle().map_err(|err| err.to_string())?;
    let RawDisplayHandle::Wayland(display) = display.as_raw() else {
        return Err("not a Wayland window".to_owned());
    };
    let handle = window.window_handle().map_err(|err| err.to_string())?;
    let RawWindowHandle::Wayland(handle) = handle.as_raw() else {
        return Err("not a Wayland window".to_owned());
    };

    // SAFETY: the display belongs to winit and outlives every window, and
    // a foreign backend never disconnects it. Our requests go through our
    // own event queues.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);

    // SAFETY: the pointer is winit's live wl_surface for this window; the
    // proxy only borrows it and never destroys it.
    let surface_id =
        unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
            .map_err(|_| "invalid surface".to_owned())?;
    let surface =
        WlSurface::from_id(&connection, surface_id).map_err(|_| "invalid surface".to_owned())?;
    Ok((connection, surface))
}

/// Asks the compositor to bring `window` to the front with the activation
/// `token`. The compositor decides; a stale token is ignored.
pub fn activate(window: &dyn iced::window::Window, token: &str) -> Result<(), String> {
    let (connection, surface) = connection_and_surface(window)?;
    let (globals, queue) =
        registry_queue_init::<Activation>(&connection).map_err(|err| err.to_string())?;
    let activation: XdgActivationV1 = globals
        .bind(&queue.handle(), 1..=1, ())
        .map_err(|_| "compositor has no xdg_activation_v1".to_owned())?;
    activation.activate(token.to_owned(), &surface);
    activation.destroy();
    connection.flush().map_err(|err| err.to_string())
}

/// The event queue state for [`activate`]: nothing to keep.
struct Activation;

impl Dispatch<WlRegistry, GlobalListContents> for Activation {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(Activation: ignore XdgActivationV1);
