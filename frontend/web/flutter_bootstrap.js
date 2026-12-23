{{flutter_js}}
{{flutter_build_config}}

// The engine loads a font for characters that no loaded one has, and picks it
// by the browser's language when several have them, as for Han characters. The
// hub has only the Japanese one, so without this an English or Thai browser
// asks for the Chinese ones first. Nothing else in the app reads this property:
// the engine takes the app's locale from `navigator.languages`.
Object.defineProperty(navigator, 'language', { value: 'ja', configurable: true });

_flutter.loader.load({
  config: {
    // From the hub, not from Google, which its CSP blocks. What is there:
    // tool/fallback_fonts.dart.
    fontFallbackBaseUrl: 'fonts/',
  },
  serviceWorkerSettings: {
    serviceWorkerVersion: {{flutter_service_worker_version}}
  }
});
