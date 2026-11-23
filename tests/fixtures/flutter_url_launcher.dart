import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(UrlProbe(result: probe()));
}

Future<String> probe() async {
  final web = await canLaunchUrl(Uri.parse('https://example.com'));
  final phone = await canLaunchUrl(Uri.parse('tel:+15555550123'));
  final custom = await canLaunchUrl(Uri.parse('ycode-unregistered://probe'));
  final opened = await launchUrl(
    Uri.parse('https://example.com/ycode'),
    mode: LaunchMode.externalApplication,
  );
  return 'https: $web\ntel: $phone\ncustom: $custom\nopened: $opened';
}

class UrlProbe extends StatelessWidget {
  const UrlProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('URL launcher probe')),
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
