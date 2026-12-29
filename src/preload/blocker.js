// Link Protect: runs a site's ad-blocking scripts before any of the page's own code does.
// Only this file can ask for them, and pages never see it: it runs apart from the page.
const { ipcRenderer, webFrame } = require('electron');

if (/^https?:$/.test(location.protocol)) {
  // Asked for synchronously on purpose. The page starts as soon as this file is done, and a script
  // that hides ads from a video player is no use once the player has already started.
  for (const script of ipcRenderer.sendSync('adblock:scripts', location.href)) {
    webFrame.executeJavaScript(script).catch(() => {});
  }
}
