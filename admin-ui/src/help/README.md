# Updating the in-app User Guide

English articles live in `articles/`. Use the same labels as the Admin UI and
explain what users can do, how to do it, and what they should see afterward.
For a new page, register its article in `topics.ts` and set `meta.help` on the
route in `admin-ui/src/router.ts`. Keep published article URLs and section IDs
stable.

The bundled screenshots in `admin-ui/public/help-screenshots/` use demo
records. To regenerate them from the Admin UI, run this from the repository
root with Docker and Playwright Chromium available:

```sh
GUIDE_SCREENSHOTS=1 just test-e2e user-guide.spec.ts --grep 'illustrated guide tasks'
GUIDE_SCREENSHOTS=1 just test-e2e dashboard-data.spec.ts
GUIDE_SCREENSHOTS=1 just test-e2e flow-packages.spec.ts
GUIDE_SCREENSHOT=ai-reports just test-e2e agent-skills.spec.ts
GUIDE_SCREENSHOT=skill-authoring just test-e2e agent-skills.spec.ts
```

Set `GUIDE_SCREENSHOT` to a single image filename to refresh just that crop.
The `ai-reports` option captures Overview, Used Models and Usage together.

The test opens the expression format reference and seeds a sample order flow,
a failed HTTP Request to the local fixture, a Library draft, and a Requests
table. It captures the relevant controls in
the light theme. Review the crops and their captions after regeneration, and
update the article's image width and height if the crop changed. Keep the
written steps complete so the guide also works without images.
