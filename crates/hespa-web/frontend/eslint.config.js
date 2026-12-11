// ESLint flat config for the Web PWA: correctness rules only (TypeScript, React hooks,
// Vite fast refresh); formatting is not linted.
import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import reactRefresh from "eslint-plugin-react-refresh";
import globals from "globals";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["node_modules", "playwright-report", "test-results", "src/lib/proto/*.gen.ts"] },
  {
    files: ["**/*.{ts,tsx}"],
    extends: [js.configs.recommended, ...tseslint.configs.recommended],
    languageOptions: {
      ecmaVersion: 2022,
      globals: { ...globals.browser },
    },
    plugins: {
      "react-hooks": reactHooks,
      "react-refresh": reactRefresh,
    },
    rules: {
      ...reactHooks.configs.flat.recommended.rules,
      // Rules written for the React Compiler, which Hespa does not use: reading refs during
      // render (virtualized timeline scroll state) and syncing state from props in effects
      // are deliberate here.
      "react-hooks/refs": "off",
      "react-hooks/set-state-in-effect": "off",
      "react-hooks/incompatible-library": "off",
      "react-hooks/exhaustive-deps": "error",
      "react-refresh/only-export-components": ["warn", { allowConstantExport: true }],
      "@typescript-eslint/no-unused-vars": [
        "error",
        { argsIgnorePattern: "^_", varsIgnorePattern: "^_", caughtErrorsIgnorePattern: "^_" },
      ],
    },
  },
  {
    // Node-side config and the Playwright suite.
    files: ["vite.config.ts", "playwright.config.ts", "e2e/**/*.ts", "eslint.config.js"],
    languageOptions: { globals: { ...globals.node } },
    // Playwright fixtures call `use(...)`, which is not React's `use` hook.
    rules: { "react-hooks/rules-of-hooks": "off" },
  },
);
