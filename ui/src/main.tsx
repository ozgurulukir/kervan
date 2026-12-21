import { render } from "solid-js/web";
import App from "./App";
import "./styles/tokens.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error(
    'Cannot mount Kervan UI because #root is missing. To fix, add <div id="root"> to index.html.',
  );
}
render(() => <App />, root);
