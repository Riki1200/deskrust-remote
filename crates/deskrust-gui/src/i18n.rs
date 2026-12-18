//! Interface language: English, or Spanish when `core/language` says so or,
//! if it is unset, when the system language is Spanish.
//!
//! Strings are looked up by their English text, as Qt's `tr()` does.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    English,
    Spanish,
}

static LANG: OnceLock<Lang> = OnceLock::new();

/// Pick the language once, at start-up. `setting` is `core/language`
/// (`es`, `en`, `es_ES`, ... or empty for the system language).
pub(crate) fn init(setting: &str) {
    let _ = LANG.set(choose(setting, system_language().as_deref()));
}

fn choose(setting: &str, system: Option<&str>) -> Lang {
    let pick = |s: &str| {
        let s = s.trim().to_ascii_lowercase();
        if s.starts_with("es") {
            Some(Lang::Spanish)
        } else if s.is_empty() || s == "c" || s == "posix" {
            None
        } else {
            Some(Lang::English)
        }
    };
    pick(setting)
        .or_else(|| system.and_then(pick))
        .unwrap_or(Lang::English)
}

/// `LC_ALL`, `LC_MESSAGES` or `LANG` on Unix; `LANG` too elsewhere (set by
/// some shells). Windows and macOS without it get English unless the
/// setting says otherwise.
fn system_language() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
}

pub(crate) fn lang() -> Lang {
    *LANG.get().unwrap_or(&Lang::English)
}

/// Translate an interface string.
pub(crate) fn tr(s: &'static str) -> &'static str {
    match lang() {
        Lang::English => s,
        Lang::Spanish => spanish(s).unwrap_or(s),
    }
}

fn spanish(s: &str) -> Option<&'static str> {
    Some(match s {
        // main window
        "This computer" => "Este equipo",
        "Computer name" => "Nombre del equipo",
        "Certificate fingerprint" => "Huella del certificado",
        "Copy" => "Copiar",
        "Share this computer's keyboard and mouse (server)" => {
            "Compartir el teclado y el ratón de este equipo (servidor)"
        }
        "Use another computer's keyboard and mouse (client)" => {
            "Usar el teclado y el ratón de otro equipo (cliente)"
        }
        "Server address" => "Dirección del servidor",
        "Host name or IP address of the server" => "Nombre o dirección IP del servidor",
        "IP address of this computer" => "Dirección IP de este equipo",
        "Configure screens…" => "Configurar pantallas…",
        "Settings…" => "Ajustes…",
        "Start" => "Iniciar",
        "Stop" => "Detener",
        "Restart" => "Reiniciar",
        "Log" => "Registro",
        "Clear" => "Vaciar",
        "Quit" => "Salir",
        "Show" => "Mostrar",
        "Hide" => "Ocultar",
        "Connected computers" => "Equipos conectados",
        "none" => "ninguno",
        "Not running" => "Detenido",
        "Starting…" => "Iniciando…",
        "Stopping…" => "Deteniendo…",
        "Disconnected" => "Desconectado",
        "Connecting…" => "Conectando…",
        "Connected" => "Conectado",
        "Waiting for clients" => "Esperando clientes",
        "Retrying in" => "Reintentando en",
        "seconds" => "segundos",
        "Encrypted with" => "Cifrado con",
        "Not encrypted" => "Sin cifrar",
        "The core process stopped unexpectedly" => "El núcleo se detuvo de forma inesperada",
        "exit code" => "código de salida",
        "Cannot start the core" => "No se puede iniciar el núcleo",
        "Enter the server address first" => "Escribe primero la dirección del servidor",
        "The computer name is not valid" => "El nombre del equipo no es válido",
        "Cannot save the settings" => "No se pueden guardar los ajustes",
        "The server refused this computer" => "El servidor rechazó este equipo",
        "the versions are not compatible" => "las versiones no son compatibles",
        "a computer with this name is already connected" => {
            "ya hay un equipo conectado con este nombre"
        }
        "the server does not know this computer: add it to the server's screen layout" => {
            "el servidor no conoce este equipo: añádelo a las pantallas del servidor"
        }
        "protocol error" => "error de protocolo",
        "Keyboard layouts missing on this computer" => {
            "Distribuciones de teclado que faltan en este equipo"
        }
        "Dismiss" => "Cerrar aviso",
        // trust
        "Trust this computer?" => "¿Confiar en este equipo?",
        "Trust this server?" => "¿Confiar en este servidor?",
        "Trust this client?" => "¿Confiar en este cliente?",
        "This is the first connection with this computer. Check that the fingerprint below matches the one shown on the other computer, in its main window." => {
            "Es la primera conexión con este equipo. Comprueba que la huella de abajo coincide con la que muestra el otro equipo en su ventana principal."
        }
        "Trust" => "Confiar",
        "Do not trust" => "No confiar",
        "Unknown computer" => "Equipo desconocido",
        "tried to connect, but it is not in the screen layout. Add it?" => {
            "intentó conectarse, pero no está en la configuración de pantallas. ¿Añadirlo?"
        }
        "Add" => "Añadir",
        "Ignore" => "Ignorar",
        "The screen layout is full" => "La cuadrícula de pantallas está llena",
        // layout editor
        "Screens" => "Pantallas",
        "Drag a computer to move it. Computers next to each other are linked: the cursor goes from one to the other across that edge." => {
            "Arrastra un equipo para moverlo. Los equipos contiguos quedan enlazados: el cursor pasa de uno a otro por ese borde."
        }
        "Columns" => "Columnas",
        "Rows" => "Filas",
        "New computer" => "Equipo nuevo",
        "Remove" => "Quitar",
        "Name" => "Nombre",
        "Aliases (comma separated)" => "Alias (separados por comas)",
        "Modifier keys" => "Teclas modificadoras",
        "Switch only from corners" => "Cambiar solo desde las esquinas",
        "Top left" => "Arriba a la izquierda",
        "Top right" => "Arriba a la derecha",
        "Bottom left" => "Abajo a la izquierda",
        "Bottom right" => "Abajo a la derecha",
        "Corner size" => "Tamaño de la esquina",
        "Fixes" => "Correcciones",
        "Caps Lock: half duplex" => "Bloq Mayús: semidúplex",
        "Num Lock: half duplex" => "Bloq Num: semidúplex",
        "Scroll Lock: half duplex" => "Bloq Despl: semidúplex",
        "XTest is Xinerama unaware" => "XTest no reconoce Xinerama",
        "Weak X11 focus" => "Foco débil en X11",
        "Hotkeys and options" => "Atajos y opciones",
        "Lines for the server's options section, e.g. keystroke(Control+Alt+Left) = switchInDirection(left)" => {
            "Líneas de la sección de opciones del servidor, por ejemplo keystroke(Control+Alt+Left) = switchInDirection(left)"
        }
        "Save" => "Guardar",
        "Cancel" => "Cancelar",
        "Error in the configuration" => "Error en la configuración",
        "line" => "línea",
        "That name is already in use" => "Ese nombre ya está en uso",
        "this computer" => "este equipo",
        "Use an external configuration file" => "Usar un archivo de configuración externo",
        "Choose the screens in the file below; the grid is not used." => {
            "Las pantallas se toman del archivo de abajo; la cuadrícula no se usa."
        }
        // settings
        "Settings" => "Ajustes",
        "General" => "General",
        "Language" => "Idioma",
        "System" => "Sistema",
        "Takes effect the next time the app starts" => {
            "Se aplica la próxima vez que se abra la aplicación"
        }
        "Start the core when the app opens" => "Iniciar el núcleo al abrir la aplicación",
        "Keep running in the tray when the window is closed" => {
            "Seguir en la bandeja al cerrar la ventana"
        }
        "Log level" => "Nivel de registro",
        "Write the log to a file" => "Guardar el registro en un archivo",
        "Network" => "Red",
        "Port" => "Puerto",
        "Interface (empty: all)" => "Interfaz (vacío: todas)",
        "Encrypt connections (TLS)" => "Cifrar las conexiones (TLS)",
        "Ask before trusting a new computer" => "Preguntar antes de confiar en un equipo nuevo",
        "Protocol" => "Protocolo",
        "Create a new certificate" => "Crear un certificado nuevo",
        "Every computer that trusts this one will ask again." => {
            "Todos los equipos que confían en este volverán a preguntar."
        }
        "Server" => "Servidor",
        "Heartbeat (ms)" => "Latido (ms)",
        "Switch delay (ms)" => "Retraso al cambiar (ms)",
        "Switch on double tap (ms)" => "Cambiar con doble toque (ms)",
        "Share the clipboard" => "Compartir el portapapeles",
        "Clipboard limit (MB)" => "Límite del portapapeles (MB)",
        "Relative mouse moves" => "Movimientos relativos del ratón",
        "Allow locking the cursor to a screen" => "Permitir bloquear el cursor en una pantalla",
        "Lock the cursor to the screen by default" => {
            "Bloquear el cursor en la pantalla por defecto"
        }
        "Keep the window in front (Windows)" => "Mantener la ventana delante (Windows)",
        "Client" => "Cliente",
        "Invert vertical scrolling" => "Invertir el desplazamiento vertical",
        "Invert horizontal scrolling" => "Invertir el desplazamiento horizontal",
        "Vertical scroll speed" => "Velocidad del desplazamiento vertical",
        "Horizontal scroll speed" => "Velocidad del desplazamiento horizontal",
        "Slow down reconnection attempts after 5 minutes" => {
            "Espaciar los reintentos de conexión tras 5 minutos"
        }
        "Use the server's keyboard layout" => "Usar la distribución de teclado del servidor",
        "Trusted computers" => "Equipos de confianza",
        "Trusted servers" => "Servidores de confianza",
        "Trusted clients" => "Clientes de confianza",
        "Forget" => "Olvidar",
        "Changes are applied by restarting the core." => {
            "Los cambios se aplican reiniciando el núcleo."
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice() {
        assert_eq!(choose("es", None), Lang::Spanish);
        assert_eq!(choose("es_ES", Some("en_US.UTF-8")), Lang::Spanish);
        assert_eq!(choose("", Some("es_DO.UTF-8")), Lang::Spanish);
        assert_eq!(choose("en", Some("es_DO.UTF-8")), Lang::English);
        assert_eq!(choose("", Some("C")), Lang::English);
        assert_eq!(choose("", None), Lang::English);
    }
}
