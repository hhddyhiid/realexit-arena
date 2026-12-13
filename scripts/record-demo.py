"""Record a short clip of the viewer playing round #999009 (docs/demo.webm)."""
from playwright.sync_api import sync_playwright
import time, os, shutil

OUT = os.path.join(os.path.dirname(__file__), '..', 'docs')
TMP = os.path.join(os.path.dirname(__file__), '..', 'build', 'video')
shutil.rmtree(TMP, ignore_errors=True)
os.makedirs(TMP, exist_ok=True)
os.makedirs(OUT, exist_ok=True)

with sync_playwright() as p:
    b = p.chromium.launch(args=["--no-sandbox"])
    ctx = b.new_context(viewport={"width": 1100, "height": 780}, device_scale_factor=1,
                        record_video_dir=TMP, record_video_size={"width": 1100, "height": 780})
    pg = ctx.new_page()
    pg.goto("http://localhost:8787/", wait_until="networkidle")
    time.sleep(1.2)
    # let the round play through
    time.sleep(7.5)
    # then verify on camera
    pg.click("#verifyBtn")
    time.sleep(3.2)
    pg.query_selector("#verify").scroll_into_view_if_needed()
    time.sleep(2.2)
    ctx.close()
    b.close()

for f in os.listdir(TMP):
    if f.endswith('.webm'):
        shutil.move(os.path.join(TMP, f), os.path.join(OUT, 'demo.webm'))
        print('wrote', os.path.join(OUT, 'demo.webm'))
