use wasm_bindgen::prelude::*;

use crate::NativeStack;
use crate::Session;

// -- WasmLsp ------------------------------------------------------------------

/// A language-server facade over the SAME knowledge base as a
/// [`Session`] -- construct it from one and every document loaded,
/// edited, or removed through either side is visible to both.
///
/// Speaks LSP JSON-RPC message *bodies* (plain JSON, no `Content-Length`
/// framing): feed each client->server message string to
/// [`handleMessage`](Self::handle_message) and forward every returned string
/// back to the client.  This is `sumo-lsp`'s transport-free dispatch core
/// (`sumo_lsp::server::dispatch_message`) -- the same handlers the native
/// stdio server runs -- driven synchronously from JS.
///
/// Lifecycle: `initialize` and `shutdown` are answered here (there is no
/// lsp-server `Connection` shell in wasm); `initialized` and `exit` are
/// no-ops.
#[wasm_bindgen]
pub struct WasmLsp {
    state: sumo_lsp::state::GlobalState<NativeStack>,
}

#[wasm_bindgen]
impl WasmLsp {
    /// Build the LSP facade sharing `prover`'s knowledge base.
    #[wasm_bindgen(constructor)]
    pub fn new(prover: &Session) -> WasmLsp {
        WasmLsp {
            state: sumo_lsp::state::GlobalState::with_session(prover.session.clone()),
        }
    }

    /// Dispatch one client->server LSP message (a JSON-RPC body as a JSON
    /// string) and return the server->client messages it produced, each as a
    /// JSON string -- the response first (for requests), then any
    /// notifications (`textDocument/publishDiagnostics`).
    #[wasm_bindgen(js_name = handleMessage)]
    pub fn handle_message(&self, json: &str) -> Result<Vec<String>, JsValue> {
        sumo_lsp::server::handle_message_json(&self.state, json).map_err(|e| JsValue::from_str(&e))
    }

    /// Apply pending debounced KB reloads (a `didChange` defers the
    /// reconcile of its buffer into the KB and the diagnostics that follow)
    /// and return the resulting server->client messages. The stdio server
    /// drives this from an idle poll; this bridge has none, so a client must
    /// call it. With `force`, every pending reload is applied now regardless
    /// of its debounce deadline -- for a client that already debounces its
    /// own edits and wants the diagnostics for the text it just sent.
    #[wasm_bindgen(js_name = flushReloads)]
    pub fn flush_reloads(&self, force: bool) -> Vec<String> {
        sumo_lsp::server::flush_reloads_json(&self.state, force)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // These run natively (the rlib target): they exercise only the
    // JsValue-free surface -- construction, the shared session, and the
    // WasmLsp JSON bridge.

    #[test]
    fn lsp_and_prover_share_one_kb() {
        let prover = Session::new();
        let lsp = WasmLsp::new(&prover);

        // Load a document through the LSP facade...
        let did_open = serde_json::json!({
            "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": "file:///shared.kif", "languageId": "kif", "version": 1,
                "text": "(subclass Dog Mammal)\n(documentation Dog EnglishLanguage \"A dog.\")\n",
            }}
        });
        let out = lsp
            .handle_message(&did_open.to_string())
            .expect("didOpen dispatches");
        assert!(
            out.iter().any(|m| m.contains("publishDiagnostics")),
            "didOpen publishes diagnostics"
        );

        // ...and observe it through the prover's session: same KB object.
        let session = prover.session.read().expect("kb lock not poisoned");
        assert!(
            session
                .kb()
                .iter_files()
                .iter()
                .any(|f| f.contains("shared.kif")),
            "file loaded via LSP is visible to the prover facade"
        );
        assert!(
            session.manpage("Dog").is_some(),
            "symbol loaded via LSP resolves through SDK introspection"
        );
    }

    #[test]
    fn lsp_tptp_preview_requests_round_trip() {
        let prover = Session::new();
        let lsp = WasmLsp::new(&prover);

        let did_open = serde_json::json!({
            "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": "file:///preview.kif", "languageId": "kif", "version": 1,
                "text": "(subclass Dog Mammal)\n",
            }}
        });
        lsp.handle_message(&did_open.to_string()).expect("didOpen");

        let export = serde_json::json!({ "id": 10, "method": "sumo/toTptp", "params": {} });
        let out = lsp.handle_message(&export.to_string()).expect("export");
        assert!(out[0].contains("fof("), "export returns rendered TPTP");

        let lookup = serde_json::json!({
            "id": 11, "method": "sumo/tptpLineForPosition",
            "params": {
                "textDocument": { "uri": "file:///preview.kif" },
                "position": { "line": 0, "character": 5 },
            }
        });
        let out = lsp.handle_message(&lookup.to_string()).expect("lookup");
        let resp: serde_json::Value = serde_json::from_str(&out[0]).expect("json");
        assert!(
            resp["result"]["line"].is_u64(),
            "cursor resolves to an export line: {resp}"
        );
    }

    #[test]
    fn lsp_lifecycle_answered_inline() {
        let prover = Session::new();
        let lsp = WasmLsp::new(&prover);

        let init = serde_json::json!({
            "id": 1, "method": "initialize",
            "params": { "capabilities": {} }
        });
        let out = lsp.handle_message(&init.to_string()).expect("initialize");
        assert_eq!(out.len(), 1);
        assert!(
            out[0].contains("\"sumo-lsp\""),
            "handshake carries server info"
        );

        let shutdown = serde_json::json!({ "id": 2, "method": "shutdown" });
        let out = lsp.handle_message(&shutdown.to_string()).expect("shutdown");
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("\"id\":2"));
    }
}
