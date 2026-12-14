import { createApp } from "vue";
import "./ui/theme/tokens.css";
import "./ui/theme/base.css";
import "./ui/theme/primitives.css";
import "./ui/theme/aurora.css";
import "./ui/theme/mochi.css";
import "./ui/theme/luxcat.css";
import "./app.css";
import App from "./App.vue";
import { codeFromHash } from "./remote/pairing.js";
import { trackViewport } from "./remote/viewport.js";

// The QR carries `#pair=<code>`: take the code, then drop the fragment so it does not stay in the address bar.
const initialCode = codeFromHash(location.hash);
if (location.hash) history.replaceState(null, "", location.pathname + location.search);

// Browsers allow service workers on HTTPS (and localhost) only, so plain http://<ip> pages run without one.
if ("serviceWorker" in navigator && window.isSecureContext) {
  navigator.serviceWorker.register("/sw.js").catch(() => {});
}

trackViewport(window);
createApp(App, { initialCode }).mount("#app");
