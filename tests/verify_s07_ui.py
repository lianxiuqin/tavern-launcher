import json
import sys
from pathlib import Path
from playwright.sync_api import sync_playwright

def main():
    if len(sys.argv) < 5:
        print("Usage: verify_s07_ui.py <ui_url> <env_data_dir> <env_port> <out_dir>", file=sys.stderr)
        sys.exit(2)

    ui_url = sys.argv[1].rstrip("/")
    env_data_dir = sys.argv[2]
    env_port = int(sys.argv[3])
    out_dir = Path(sys.argv[4])
    out_dir.mkdir(parents=True, exist_ok=True)

    result = {
        "desktop_zh_ok": False,
        "zero_ct_entries": False,
        "theme_switch_ok": False,
        "mobile_layout_ok": False,
        "created_via_ui": False,
        "started_via_ui": False,
        "open_origin": None,
        "cross_origin_blocked": False,
    }

    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        context = browser.new_context(viewport={"width": 1280, "height": 800})
        page = context.new_page()
        page.goto(f"{ui_url}/", wait_until="networkidle")

        assert "Tavern Launcher" in page.locator(".brand").inner_text()
        assert page.locator("#panel-environments h1").inner_text() == "我的环境"
        assert page.locator("#btnToggleCreate").inner_text() == "新建环境"
        for tab, heading in [("devices", "设备与局域网"), ("faults", "故障与诊断"), ("settings", "设置")]:
            page.click(f"button.nav-btn[data-tab='{tab}']")
            assert page.locator(f"#panel-{tab} h1").inner_text() == heading
            assert page.locator(f"#panel-{tab}").is_visible()
        assert page.locator("#btnGlobalExit").is_visible()
        assert "24.24.0" in page.locator("#panel-settings").inner_text()
        result["desktop_zh_ok"] = True

        forbidden = ["CordisTavern", "async-opt", "异步优化版", "插件兼容层"]
        lower_text = page.locator("body").text_content().lower()
        for word in forbidden:
            assert word.lower() not in lower_text, f"Forbidden v1 term found: {word}"
        result["zero_ct_entries"] = True

        # Switch to Settings tab and verify theme selector light/dark/system
        page.click("#themeSelect [data-theme-choice=light]")
        light_bg = page.evaluate("getComputedStyle(document.body).backgroundColor")
        assert page.evaluate("document.documentElement.getAttribute('data-theme')") == "light"

        page.click("#themeSelect [data-theme-choice=dark]")
        dark_bg = page.evaluate("getComputedStyle(document.body).backgroundColor")
        assert page.evaluate("document.documentElement.getAttribute('data-theme')") == "dark"
        assert light_bg != dark_bg, f"Expected distinct light ({light_bg}) and dark ({dark_bg}) backgrounds"

        page.reload(wait_until="networkidle")
        assert page.locator("html").get_attribute("data-theme") == "dark"
        page.click("header [data-theme-choice=system]")
        for tone in ["dark", "light"]:
            page.emulate_media(color_scheme=tone)
            page.wait_for_selector(f"html[data-theme=system][data-tone={tone}]")
        result["theme_switch_ok"] = True

        # Return to Environments tab and create blank ST 1.19.1 environment via UI
        page.click("button.nav-btn[data-tab='environments']")
        page.click("#btnToggleCreate")
        assert page.locator("#modalTitle").inner_text() == "新建环境"
        assert page.input_value("#installMode") == "online"
        page.select_option("#installMode", "blank")
        page.fill("#newEnvId", "env-s07")
        page.fill("#newEnvName", "主酒馆 S07")
        page.fill("#newEnvPort", str(env_port))
        page.fill("#newEnvDataDir", env_data_dir)
        page.click("#btnSubmitCreate")

        page.wait_for_selector("text=主酒馆 S07", timeout=10000)
        result["created_via_ui"] = True

        # Start environment via UI button
        start_btn = page.locator("button[data-act='start'][data-id='env-s07']")
        start_btn.click()
        open_btn = page.locator("button[data-act='open'][data-id='env-s07']")
        open_btn.wait_for(state="visible", timeout=90000)
        result["started_via_ui"] = True
        result["open_origin"] = open_btn.get_attribute("data-origin")
        assert result["open_origin"] == f"http://st-env-s07.localhost:{env_port}"
        assert page.locator("article canvas").evaluate("c => c.getContext('2d').getImageData(80,40,1,1).data[3]") == 255
        page.click("article [data-act=more]")
        page.click("#modal [data-act=info]")
        assert result["open_origin"] in page.locator("#modal").inner_text()
        page.click("#modal [data-act=cancel]")

        page.screenshot(path=str(out_dir / "s07-desktop-1280x800.png"), full_page=True)

        # Mobile responsive viewport check (390x844)
        page.set_viewport_size({"width": 390, "height": 844})
        page.wait_for_timeout(200)
        overflow = page.evaluate("document.documentElement.scrollWidth > window.innerWidth + 2")
        assert not overflow, "Mobile viewport has horizontal overflow"
        result["mobile_layout_ok"] = True
        page.screenshot(path=str(out_dir / "s07-mobile-390x844.png"), full_page=True)

        browser.close()

    # Cross-origin check from simulated ST origin
    import urllib.request, urllib.error
    req = urllib.request.Request(
        f"{ui_url}/api/v1/environments",
        headers={"Origin": f"http://st-env-s07.localhost:{env_port}"},
    )
    try:
        urllib.request.urlopen(req, timeout=5)
        raise AssertionError("Cross-origin request to UI proxy unexpectedly succeeded")
    except urllib.error.HTTPError as e:
        assert e.code == 403, f"Expected 403, got {e.code}"
        result["cross_origin_blocked"] = True

    print(json.dumps(result, ensure_ascii=False, indent=2))

if __name__ == "__main__":
    main()
