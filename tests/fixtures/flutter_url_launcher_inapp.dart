import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(InAppProbe(result: probe()));
}

/// Opens a page in SFSafariViewController, closes it from Dart, then opens a
/// second page to check that the plugin released its first session.
Future<String> probe() async {
  final first = await launchUrl(
    Uri.parse('https://example.com/in-app'),
    mode: LaunchMode.inAppBrowserView,
  );
  await closeInAppWebView();
  final second = await launchUrl(
    Uri.parse('https://example.com/in-app-2'),
    mode: LaunchMode.inAppBrowserView,
  );
  return 'in-app: $first\nclosed\nagain: $second';
}

class InAppProbe extends StatelessWidget {
  const InAppProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('In-app browser probe')),
        body: Center(
          child: FutureBuilder<String>(
            future: result,
            builder: (context, snapshot) {
              return Text(
                snapshot.data ??
                    (snapshot.hasError
                        ? 'Error: ${snapshot.error}'
                        : 'Loading'),
              );
            },
          ),
        ),
      ),
    );
  }
}
