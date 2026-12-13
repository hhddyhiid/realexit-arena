"""Screenshots of the round viewer, used in the README and the submission."""
from playwright.sync_api import sync_playwright
import time, sys, os

OUT = os.path.join(os.path.dirname(__file__), '..', 'docs')
os.makedirs(OUT, exist_ok=True)

with sync_playwright() as p:
    b = p.chromium.launch(args=["--no-sandbox"])
    pg = b.new_page(viewport={"width": 1280, "height": 860}, device_scale_factor=2)
    pg.goto("http://localhost:8787/", wait_until="networkidle")
    time.sleep(3)
    pg.screenshot(path=os.path.join(OUT, "shot-hero.png"))
    # let the round play to the end so the board and the tape show the finish
    time.sleep(8.5)
    pg.query_selector("#round").screenshot(path=os.path.join(OUT, "shot-round.png"))
    pg.click("#verifyBtn")
    time.sleep(1)
    pg.query_selector("#verify").screenshot(path=os.path.join(OUT, "shot-verify.png"))
    pg.screenshot(path=os.path.join(OUT, "shot-full.png"), full_page=True)
    print("ok")
    b.close()
