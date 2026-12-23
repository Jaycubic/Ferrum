// SPDX-License-Identifier: AGPL-3.0-only
import { defineConfig, mergeConfig } from "vitest/config";
import base from "./vite.config.ts";

export default mergeConfig(base, defineConfig({ test: { include: ["test/**/*.test.ts"], environment: "node" } }));
