"""Verify multi-instance *.localhost login, multi-tab reuse, and logout isolation in Chromium."""
import argparse
import json
import sys


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--origin-a", required=True)
    parser.add_argument("--origin-b", required=True)
    parser.add_argument("--origin-c", required=True)
    args = parser.parse_args()

    from playwright.sync_api import sync_playwright

    origins = [args.origin_a, args.origin_b, args.origin_c]
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        try:
            ctx = browser.new_context(service_workers="block")
            ctx.route(
                "**/*",
                lambda route: route.continue_()
                if any(route.request.url.startswith(o + "/") or route.request.url == o for o in origins)
                else route.abort(),
            )

            # 1. Open origin A (enableUserAccounts=true) -> login as default-user via ST login page
            page_a = ctx.new_page()
            resp_a = page_a.goto(args.origin_a, wait_until="domcontentloaded", timeout=60000)
            assert resp_a and resp_a.ok, f"origin A failed: {resp_a}"
            # If on /login, click default user login button
            if "/login" in page_a.url or page_a.locator("#login_button").count() > 0:
                page_a.wait_for_selector("#login_button", timeout=20000)
                page_a.locator("#login_button").click()
            page_a.wait_for_function("() => !!document.querySelector('#send_textarea')", timeout=40000)

            # 2. Open origin B (enableUserAccounts=true) -> login separately
            page_b = ctx.new_page()
            resp_b = page_b.goto(args.origin_b, wait_until="domcontentloaded", timeout=60000)
            assert resp_b and resp_b.ok, f"origin B failed: {resp_b}"
            if "/login" in page_b.url or page_b.locator("#login_button").count() > 0:
                page_b.wait_for_selector("#login_button", timeout=20000)
                page_b.locator("#login_button").click()
            page_b.wait_for_function("() => !!document.querySelector('#send_textarea')", timeout=40000)

            # 3. Open origin C (standard single-user mode) -> verify loads independently
            page_c = ctx.new_page()
            resp_c = page_c.goto(args.origin_c, wait_until="domcontentloaded", timeout=60000)
            assert resp_c and resp_c.ok, f"origin C failed: {resp_c}"
            page_c.wait_for_function("() => !!document.querySelector('#send_textarea')", timeout=40000)

            # 4. Multi-tab reuse on origin A: open second tab, must land directly in ST without /login
            page_a2 = ctx.new_page()
            page_a2.goto(args.origin_a, wait_until="domcontentloaded", timeout=60000)
            page_a2.wait_for_function("() => !!document.querySelector('#send_textarea')", timeout=30000)
            assert "/login" not in page_a2.url, f"Tab 2 of A was unexpectedly redirected to login: {page_a2.url}"

            # 5. Verify distinct session cookies per *.localhost hostname
            cookies_a = [c for c in ctx.cookies(args.origin_a) if c["name"].startswith("session-") and not c["name"].endswith(".sig")]
            cookies_b = [c for c in ctx.cookies(args.origin_b) if c["name"].startswith("session-") and not c["name"].endswith(".sig")]
            assert len(cookies_a) == 1 and len(cookies_b) == 1
            assert cookies_a[0]["domain"] != cookies_b[0]["domain"]
            assert cookies_a[0]["value"] != cookies_b[0]["value"]

            # 6. Logout of A via ST API inside page A -> verify A's authenticated /version returns 403
            #    while B's authenticated /version STILL returns 200 (cross-host login isolation)!
            logout_status = page_a.evaluate(
                """async () => {
                    const tok = (await (await fetch('/csrf-token')).json()).token;
                    const r = await fetch('/api/users/logout', {
                        method: 'POST',
                        headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': tok },
                        body: '{}'
                    });
                    return r.status;
                }"""
            )
            assert logout_status in (200, 204), f"Logout A failed with HTTP {logout_status}"

            a2_after = page_a2.evaluate("async () => (await fetch('/version')).status")
            assert a2_after == 403, f"Expected tab 2 of A to be logged out (403), got {a2_after}"

            b_after = page_b.evaluate("async () => (await fetch('/version')).status")
            assert b_after == 200, f"Expected B to remain logged in (200) after A logged out, got {b_after}"

            # Reload B: must STILL be logged in!
            page_b.reload(wait_until="domcontentloaded", timeout=30000)
            page_b.wait_for_function("() => !!document.querySelector('#send_textarea')", timeout=30000)
            assert "/login" not in page_b.url, f"B lost login after A logged out: {page_b.url}"

            print(
                json.dumps(
                    {
                        "chromium": browser.version,
                        "multiTabReuseA": True,
                        "distinctSessionCookies": True,
                        "logoutAIsolatedFromB": True,
                        "originCLoaded": True,
                    },
                    indent=2,
                )
            )
        finally:
            browser.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(f"BROWSER TEST FAILED: {exc}", file=sys.stderr)
        sys.exit(1)
