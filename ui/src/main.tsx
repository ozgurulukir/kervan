import { render } from "solid-js/web";
import App from "./App";
import { createTransport } from "./transport/createTransport";
import { bootVendorBundles } from "./vendor/loader";
import "./styles/tokens.css";
import "./styles/surface.css";
import "./styles/layout.css";
import "./styles/chat.css";
import "./styles/composer.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error(
    'Cannot mount Kervan UI because #root is missing. To fix, add <div id="root"> to index.html.',
  );
}
// One selection point (#1240): Tauri webview gets direct daemon IPC,
// browsers get the WebSocket transport. Same components above the seam.
const transport = createTransport();
transport.connect();
void bootVendorBundles();
render(() => <App transport={transport} />, root);
