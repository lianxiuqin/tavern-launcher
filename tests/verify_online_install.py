"""Run against the packaged Windows layout in a fresh directory, with its own profile.
The provided cache must be populated by the ignored live_source_install test.
"""
import json
import shutil
import socket
import subprocess
import sys
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from playwright.sync_api import sync_playwright


def main(work, binaries, runtime, cache, bundle):
    profile = work / "profile"
    shutil.copytree(binaries, work / "app")
    (work / "app/runtime").mkdir()
    shutil.copyfile(runtime, work / "app/runtime/node.exe")
    shutil.copytree(cache, profile / "st-cache")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1",0))
        port=sock.getsockname()[1]
    gui=subprocess.Popen([str(work/"app/tavern-launcher.exe"),"--profile-dir",str(profile),"--headless-ui-port",str(port)], creationflags=subprocess.CREATE_NO_WINDOW)
    base=f"http://127.0.0.1:{port}"
    requests=[]
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            start=int(self.headers.get("Range","bytes=0-").split("=")[1].rstrip("-"))
            requests.append((self.path,start))
            size=bundle.stat().st_size
            self.send_response(206 if start else 200)
            self.send_header("Content-Length",str(size-start))
            if start:
                self.send_header("Content-Range",f"bytes {start}-{size-1}/{size}")
            self.end_headers()
            with bundle.open("rb") as source:
                source.seek(start)
                if self.path=="/drop":
                    self.wfile.write(source.read(1024*1024))
                else:
                    shutil.copyfileobj(source,self.wfile)
    server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
    Thread(target=server.serve_forever,daemon=True).start()
    try:
        for i in range(120):
            try:
                with urllib.request.urlopen(base+"/api/v1/health",timeout=1) as r:
                    if json.load(r)["ok"]:break
            except OSError:time.sleep(.1)
        else: raise RuntimeError("Bundled daemon did not start")
        print("daemon ready",flush=True)
        with sync_playwright() as p:
            b=p.chromium.launch()
            t=b.new_page(viewport={"width":390,"height":844},color_scheme="dark")
            t.set_default_timeout(6000)
            t.on("pageerror",lambda e: print(e,flush=True))
            t.goto(base,wait_until="networkidle")
            def create(key,port,mode):
                t.click("#btnToggleCreate")
                t.fill("#newEnvName",key)
                t.fill("#newEnvId",key)
                t.fill("#newEnvPort",str(port))
                t.select_option("#installMode",mode)
                if mode=="custom":
                    t.fill("#primaryUrl",f"http://127.0.0.1:{server.server_port}/drop")
                    t.fill("#mirrorUrl",f"http://127.0.0.1:{server.server_port}/resume")
                t.screenshot(path=str(work/(mode+"-form.png")))
                t.click("#btnSubmitCreate")
                t.wait_for_selector(".install-progress",timeout=10000)
                t.screenshot(path=str(work/(mode+"-progress.png")))
                t.wait_for_selector(f"button[data-act=start][data-id={key}]",timeout=120000)
                assert (profile/"environments"/key/"program/stock/server.js").is_file()
                print(mode,"installed",flush=True)
            create("main",28161,"online")
            t.click("button[data-act=start][data-id=main]")
            t.wait_for_selector("button[data-act=open][data-id=main]",timeout=165000)
            t.screenshot(path=str(work/"running.png"))
            t.click("button[data-act=stop]")
            t.click("button[data-act=halt]")
            t.wait_for_selector("button[data-act=start]",timeout=35000)
            print("source started and stopped",flush=True)
            create("second",28162,"custom")
            assert requests==[("/drop",0),("/resume",1024*1024)],requests
            print("mirror and resume OK",flush=True)
            b.close()
    finally:
        server.shutdown()
        try:
            urllib.request.urlopen(urllib.request.Request(base+"/api/v1/shutdown",data=b"{}",headers={"Content-Type":"application/json"}),timeout=15).close()
        finally:
            gui.terminate()
            gui.wait(10)


if __name__=="__main__":
    main(*(Path(x).resolve() for x in sys.argv[1:]))
