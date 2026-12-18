"""Exercise the UI inside a packaged APK without requiring a connected phone."""
import sys
import zipfile
from pathlib import Path
from playwright.sync_api import sync_playwright

BRIDGE = """
window.night = true;
window.TavernAndroidBridge = {
  isSystemDark: () => window.night,
  importOfflineBundle: id => window.imported = id,
  openTavern: (id, origin) => window.opened = [id, origin],
  openExternalBrowser: url => window.externalBrowserUrl = url,
  callApi(method, path, body) {
    const req = JSON.parse(body);
    if (method === 'POST') {
      if (path === '/api/v1/environments') {
        envs[req.env_id] = {...req, local_hostname:'st-'+req.env_id+'.localhost', st_version:'1.19.1',
          build_number:1, state:'stopped', data_root:'/data/user/0/'+req.env_id};
      } else {
        const [id, op] = path.split('/').slice(-2);
        if (op === 'start') {
          Object.values(envs).forEach(e => e.state = 'stopped');
          envs[id].state = 'running';
        } else if (op === 'stop') envs[id].state='stopped';
        else if (op === 'delete') delete envs[id];
        else throw Error(path);
      }
    }
    return JSON.stringify({ok:true, data:{environments:envs, faults:[]}});
  }
};
const envs = {};
"""

def main(apk):
    ui = Path(__file__).resolve().parents[1] / "ui"
    with zipfile.ZipFile(apk) as archive:
        assets = {}
        for file in ui.rglob("*"):
            if file.is_file():
                name = file.relative_to(ui).as_posix()
                assets[name] = archive.read("assets/ui/" + name)
                assert assets[name] == file.read_bytes(), name
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        page = browser.new_page(viewport={"width": 390, "height": 844}, color_scheme="light", is_mobile=True)
        page.set_default_timeout(4000)
        origin = "https://ui.tavernlauncher.local/"
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.add_init_script(BRIDGE)

        def respond(route):
            name = route.request.url[len(origin):]
            if name not in assets:
                route.abort()
                return
            mime = {"html": "text/html", "css": "text/css", "js": "application/javascript",
                    "json": "application/json"}[name.split(".")[-1]]
            route.fulfill(body=assets[name], content_type=mime + "; charset=utf-8")

        page.route("**/*", respond)
        page.goto(origin + "index.html")
        page.wait_for_selector("html[data-tone=dark]")
        page.evaluate("night=false;dispatchEvent(new Event('systemthemechange'))")
        assert page.locator("html").get_attribute("data-tone") == "light"
        page.click("header [data-theme-choice=dark]")
        page.reload()
        page.wait_for_selector("html[data-theme=dark]")
        assert page.locator("#btnGlobalExit").is_hidden()
        for env_id in ["main", "test"]:
            page.click("#btnToggleCreate")
            assert page.locator("#dataDirField").is_hidden()
            page.select_option("#installMode", "blank")
            page.fill("#newEnvId", env_id)
            page.fill("#newEnvName", env_id + " <sample>")
            page.click("#btnSubmitCreate")
            page.wait_for_selector(f"article[data-env={env_id}]")
        assert page.locator("article sample").count() == 0
        page.click("article[data-env=main] [data-act=more]")
        page.click("[data-act=import-bundle]")
        assert page.evaluate("imported") == "main"
        page.click("[data-id=main][data-act=start]")
        page.click("[data-id=main][data-act=open]")
        assert page.evaluate("opened") == ["main", "http://st-main.localhost:8000"]
        page.click("[data-tab=settings]")
        assert page.locator("#androidSettings").is_visible()
        page.click("[data-open-mode=browser]")
        page.click("[data-tab=environments]")
        page.click("[data-id=main][data-act=open]")
        assert page.evaluate("externalBrowserUrl") == "http://st-main.localhost:8000/"
        page.click("[data-tab=settings]")
        page.click("[data-open-mode=webview]")
        page.click("[data-tab=environments]")
        page.click("[data-id=test][data-act=start]")
        page.click("[data-act=run]")
        assert page.locator("[data-id=test][data-act=open]").is_visible()
        assert page.locator("article .tag.on").count() == 1
        for width in [320, 390, 768]:
            page.set_viewport_size({"width": width, "height": 820})
            for tab in ["devices", "faults", "settings", "environments"]:
                page.click(f"[data-tab={tab}]")
                assert not page.evaluate("document.documentElement.scrollWidth > innerWidth"), (tab, width)
        page.click("[data-act=stop]")
        page.click("[data-act=halt]")
        page.click("article[data-env=test] [data-act=more]")
        page.click("[data-act=delete]")
        page.click("[data-act=remove]")
        assert page.locator("article").count() == 1
        assert not errors, errors
        browser.close()
    print("PASS: packaged assets, simulated Android bridge, theme, lifecycle, mobile layouts")


if __name__ == "__main__":
    main(sys.argv[1])
