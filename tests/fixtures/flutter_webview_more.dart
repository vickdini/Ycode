import 'package:flutter/material.dart';
import 'package:webview_flutter/webview_flutter.dart';

/// Checks what the webview fixture (flutter_webview.dart) doesn't: progress
/// and URL changes, which reach Dart through key-value observation of the
/// WKWebView, and JavaScript dialogs, which reach Dart through the
/// WKUIDelegate. The page loads with https://ycode.test/page as its base URL.
/// Tapping its "Ask" button shows an alert, a confirm, and a prompt, which
/// Dart answers; the page posts the answers to the "Ycode" JavaScript channel
/// and then moves to #done, a same-document navigation that changes the URL.
/// Each state is printed as a `webview more probe:` line for the test:
///
///   progress: 100                      the last onProgress value
///   url: https://ycode.test/page#done  the last onUrlChange URL
///   alert: hello                       the alert's message
///   confirm: Continue?                 the confirm's message
///   answers: confirm=true prompt=Ann!  what confirm() and prompt() returned
///                                      to the page
void main() =>
    runApp(const MaterialApp(home: WebViewMoreProbe(), debugShowCheckedModeBanner: false));

const page = '''
<!DOCTYPE html>
<html>
<head>
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Ycode dialogs</title>
<style>
  html, body { margin: 0; height: 100%; background: #1aa64b; font-family: sans-serif; }
  #ask { position: absolute; left: 20px; top: 20px; width: 200px; height: 80px;
         font-size: 28px; background: #ffd400; border: none; }
  #out { position: absolute; left: 20px; top: 120px; font-size: 24px; color: white; }
</style>
</head>
<body>
<button id="ask" onclick="ask()">Ask</button>
<div id="out">waiting</div>
<script>
function ask() {
  alert('hello');
  var confirmed = confirm('Continue?');
  var name = prompt('Name?', 'Ann');
  document.body.style.background = '#1e50e6';
  document.getElementById('out').textContent = name;
  Ycode.postMessage('confirm=' + confirmed + ' prompt=' + name);
  location.hash = 'done';
}
</script>
</body>
</html>
''';

class WebViewMoreProbe extends StatefulWidget {
  const WebViewMoreProbe({super.key});

  @override
  State<WebViewMoreProbe> createState() => _WebViewMoreProbeState();
}

class _WebViewMoreProbeState extends State<WebViewMoreProbe> {
  late final WebViewController controller;
  int progress = -1;
  String url = '-';
  String alert = '-';
  String confirmMessage = '-';
  String answers = '-';

  @override
  void initState() {
    super.initState();
    controller = WebViewController()
      ..setJavaScriptMode(JavaScriptMode.unrestricted)
      ..addJavaScriptChannel(
        'Ycode',
        onMessageReceived: (received) => setState(() => answers = received.message),
      )
      ..setNavigationDelegate(
        NavigationDelegate(
          onProgress: (value) => setState(() => progress = value),
          onUrlChange: (change) => setState(() => url = change.url ?? 'null'),
        ),
      )
      ..setOnJavaScriptAlertDialog((request) async {
        setState(() => alert = request.message);
      })
      ..setOnJavaScriptConfirmDialog((request) async {
        setState(() => confirmMessage = request.message);
        return true;
      })
      ..setOnJavaScriptTextInputDialog((request) async {
        return '${request.defaultText ?? ''}!';
      })
      ..loadHtmlString(page, baseUrl: 'https://ycode.test/page');
  }

  @override
  Widget build(BuildContext context) {
    final status =
        'progress: $progress\nurl: $url\nalert: $alert\nconfirm: $confirmMessage\nanswers: $answers';
    // ignore: avoid_print
    print('webview more probe: ${status.replaceAll('\n', ' | ')}');
    return Scaffold(
      backgroundColor: Colors.white,
      appBar: AppBar(title: const Text('Web view')),
      body: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(height: 240, child: WebViewWidget(controller: controller)),
          Padding(
            padding: const EdgeInsets.all(12),
            child: Text(status, style: const TextStyle(fontSize: 20)),
          ),
        ],
      ),
    );
  }
}
