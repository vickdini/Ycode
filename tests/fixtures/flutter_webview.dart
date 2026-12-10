import 'package:flutter/material.dart';
import 'package:webview_flutter/webview_flutter.dart';

/// Loads an inline page into a WebViewWidget (webview_flutter, WKWebView on
/// iOS). The page is green with a large "Send" button that posts "clicked"
/// to the Dart side through the "Ycode" JavaScript channel. Once the page
/// has loaded, Dart reads its title with runJavaScriptReturningResult; the
/// Flutter "Run JS" button below the web view runs JavaScript that turns the
/// page blue and writes "from dart" into it, then reads that text back. The
/// lines under the web view show what Dart saw, and each state is printed as
/// a `webview probe:` line for the test:
///
///   events: started finished           navigation delegate callbacks
///   title: Ycode page                  the evaluated document.title
///   js: clicked                        a message from the page
///   blocked: 1                         a navigation the delegate prevented
///   dart: from dart                    the text Dart's JavaScript wrote
void main() => runApp(const MaterialApp(home: WebViewProbe(), debugShowCheckedModeBanner: false));

const page = '''
<!DOCTYPE html>
<html>
<head>
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Ycode page</title>
<style>
  html, body { margin: 0; height: 100%; background: #1aa64b; font-family: sans-serif; }
  #send { position: absolute; left: 20px; top: 20px; width: 200px; height: 80px;
          font-size: 28px; background: #ffd400; border: none; }
  #out { position: absolute; left: 20px; top: 120px; font-size: 24px; color: white; }
</style>
</head>
<body>
<button id="send" onclick="Ycode.postMessage('clicked'); location.href = 'https://blocked.invalid/';">Send</button>
<div id="out">waiting</div>
</body>
</html>
''';

class WebViewProbe extends StatefulWidget {
  const WebViewProbe({super.key});

  @override
  State<WebViewProbe> createState() => _WebViewProbeState();
}

class _WebViewProbeState extends State<WebViewProbe> {
  late final WebViewController controller;
  final events = <String>[];
  String title = '-';
  String message = '-';
  String readBack = '-';
  int blocked = 0;

  @override
  void initState() {
    super.initState();
    controller = WebViewController()
      ..setJavaScriptMode(JavaScriptMode.unrestricted)
      ..addJavaScriptChannel(
        'Ycode',
        onMessageReceived: (received) => setState(() => message = received.message),
      )
      ..setNavigationDelegate(
        NavigationDelegate(
          onPageStarted: (_) => setState(() => events.add('started')),
          onPageFinished: (_) async {
            setState(() => events.add('finished'));
            final result = await controller.runJavaScriptReturningResult('document.title');
            setState(() => title = '$result'.replaceAll('"', ''));
          },
          onNavigationRequest: (request) {
            if (request.url.contains('blocked')) {
              setState(() => blocked += 1);
              return NavigationDecision.prevent;
            }
            return NavigationDecision.navigate;
          },
        ),
      )
      ..loadHtmlString(page);
  }

  @override
  Widget build(BuildContext context) {
    final status =
        'events: ${events.join(' ')}\ntitle: $title\njs: $message\nblocked: $blocked\ndart: $readBack';
    // ignore: avoid_print
    print('webview probe: ${status.replaceAll('\n', ' | ')}');
    return Scaffold(
      backgroundColor: Colors.white,
      appBar: AppBar(title: const Text('Web view')),
      body: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(height: 240, child: WebViewWidget(controller: controller)),
          Padding(
            padding: const EdgeInsets.all(12),
            child: ElevatedButton(
              onPressed: () async {
                await controller.runJavaScript(
                  "document.body.style.background = '#1e50e6';"
                  "document.getElementById('out').textContent = 'from dart';",
                );
                final text = await controller.runJavaScriptReturningResult(
                  "document.getElementById('out').textContent",
                );
                setState(() => readBack = '$text'.replaceAll('"', ''));
              },
              child: const Text('Run JS'),
            ),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            child: Text(status, style: const TextStyle(fontSize: 20)),
          ),
        ],
      ),
    );
  }
}
