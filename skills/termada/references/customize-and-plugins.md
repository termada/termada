# Termada Customization, Hooks & Plugins Reference

All configuration lives under `~/.config/termada/` (respecting `XDG_CONFIG_HOME`).

## Quick Commands
```sh
termada config path              # Print active config file path
termada config validate          # Validate config, themes, and layouts
termada customize                # Open an agent inside ~/.config/termada/ with customization docs
termada bar ...                  # Inspect or update tab/status bar layout
termada layout ...               # Save, list, or apply named window layouts
termada shot [OUTPUT.txt]        # Capture the live terminal screen for inspection
termada plugin list|enable|disable|log
```

## Drop-in Event Hooks
Place executable scripts in `~/.config/termada/hooks/<event>.d/` (e.g. `turn.ended.d/notify.sh`).
Each hook receives:
- `TERMADA_EVENT` — event kind name
- `TERMADA_EVENT_JSON` — full JSON event payload
- `TERMADA_API_SOCKET` — daemon API socket path for follow-up RPC calls

## Program Status Reporting (OSC)
Any program running inside a Termada pane can report rich status directly to the sidebar without a hook:
- **OSC 7501**: Structured program status (`\x1b]7501;...\x07`) shown beside the pane.
- **OSC 7577**: Terminal notifications forwarded through Termada.

## Plugins
A plugin is a folder containing `termada-plugin.toml` that can:
- Register custom sidebar, dock, or replacement panels (`plugin.view`)
- Subscribe to lifecycle events (`TERMADA_PLUGIN_EVENT` / `TERMADA_PLUGIN_EVENT_JSON`)
- Expose actions in the command palette and pane menus
- Call any daemon RPC via `termada api call` over `TERMADA_API_SOCKET`
