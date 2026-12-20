// The switch for the debugger tools. Chrome does not let an extension hold the `debugger` permission as an optional one, so the
// extension holds it and this switch, which is off until the person turns it on here, is what lets the service worker use it.
// The service worker reads `debugger` from storage before every use and lets go of every tab the moment it is turned off.
const api = globalThis.browser ?? globalThis.chrome;
const state = document.getElementById("state");
const button = document.getElementById("toggle");

async function show() {
  const on = (await api.storage.local.get("debugger")).debugger === true;
  state.textContent = on ? "on" : "off";
  button.textContent = on ? "Turn off" : "Turn on";
  button.dataset.on = String(on);
}

button.addEventListener("click", async () => {
  await api.storage.local.set({ debugger: button.dataset.on !== "true" });
  await show();
});
api.storage.onChanged.addListener(show);
show();
