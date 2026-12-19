// A comparison that opens on the class map, so every entity on the canvas was
// drawn by exploring. Fixture: tests/fixtures/gen.py, served on :3903.
import { test, expect } from '@playwright/test';

const BASE = 'http://localhost:3903';
const FN = 'https://ontosys.io/id/fixture/fn/src/demo.c/';
const node = (page, iri) => page.locator(`#graph g.node[data-iri="${iri}"]`);

test('an entity drawn from the panel shows its change (regression)', async ({ page }) => {
  await page.addInitScript(() => { if (!sessionStorage.getItem('init')) { localStorage.clear(); sessionStorage.setItem('init', '1'); } });
  await page.goto(BASE + '/');
  await expect(page.locator('#graph g.node.cls').first()).toBeVisible();
  // f02 is unchanged; f01, which calls it, changed since the baseline
  await page.locator('#search').fill('f02');
  await page.locator(`#results .row[data-iri="${FN}f02"]`).click();
  await expect(node(page, FN + 'f02')).toHaveCount(1);
  await expect(node(page, FN + 'f01')).toHaveCount(0);
  const callers = page.locator('#detail .group', { has: page.locator('.ghead', { hasText: '←' }) }).filter({ hasText: 'f01' });
  await callers.locator('button.addall').click();
  await expect(node(page, FN + 'f01')).toHaveClass(/st-changed/);
  await expect(node(page, FN + 'f02')).toHaveClass(/st-unchanged/);
});

test('the delta names both builds, in the Delta tab and in a change', async ({ page }) => {
  await page.goto(BASE + '/');
  await expect(page.locator('#graph g.node.cls').first()).toBeVisible();
  // the fixtures have no build record: the builds go by their roles
  await page.locator('#tab-delta-btn').click();
  await expect(page.locator('#tab-delta .card b')).toHaveText('baseline → current');
  await page.locator('#tabs [data-tab=explore]').click();
  await page.locator('#search').fill('f01');
  await page.locator(`#results .row[data-iri="${FN}f01"]`).click();
  await expect(page.locator('#detail h3', { hasText: 'Change' })).toContainText('Change baseline → current');
});
