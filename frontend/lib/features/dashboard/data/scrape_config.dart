/// What to add to `prometheus.yml` to read [hub]'s `/metrics`.
String scrapeConfig(Uri hub) =>
    '''
scrape_configs:
  - job_name: incus-ui
    scheme: ${hub.scheme}
    static_configs:
      - targets: ["${hub.authority}"]
    authorization:
      credentials: "PUT THE TOKEN HERE"
''';
