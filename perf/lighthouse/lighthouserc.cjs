// SPDX-License-Identifier: AGPL-3.0-only
// The budget of the Store's pages, on a middling phone on 4G, which is what
// Lighthouse pretends to be unless told otherwise.
const error = (limit) => ["error", limit];

module.exports = {
  ci: {
    collect: {
      url: JSON.parse(process.env.LYNERRUM_PAGES),
      numberOfRuns: process.env.LYNERRUM_LOAD === "long" ? 5 : 3,
      settings: { chromeFlags: "--headless=new", onlyCategories: ["performance", "accessibility", "best-practices", "seo"] },
    },
    assert: {
      // The middle one of the runs, because shared machines have bad moments.
      aggregationMethod: "median",
      assertions: {
        "largest-contentful-paint": error({ maxNumericValue: 2500 }),
        "cumulative-layout-shift": error({ maxNumericValue: 0.1 }),
        "total-blocking-time": error({ maxNumericValue: 300 }),
        "categories:accessibility": error({ minScore: 0.95 }),
        "categories:seo": error({ minScore: 0.9 }),
        "categories:performance": ["warn", { minScore: 0.85 }],
        "errors-in-console": error({ maxLength: 0 }),
      },
    },
    // Results stay with the job. Nothing is sent to a public server.
    upload: { target: "filesystem", outputDir: process.env.LYNERRUM_RESULTS },
  },
};
