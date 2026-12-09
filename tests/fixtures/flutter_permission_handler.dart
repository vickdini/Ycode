import 'package:flutter/material.dart';
import 'package:permission_handler/permission_handler.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(PermissionHandlerProbe(result: probe()));
}

// The permissions the fixture's Podfile enables in permission_handler_apple,
// and speech recognition, which it leaves out.
const permissions = {
  'camera': Permission.camera,
  'microphone': Permission.microphone,
  'photos': Permission.photos,
  'location': Permission.locationWhenInUse,
  'contacts': Permission.contacts,
  'calendar': Permission.calendarFullAccess,
  'notification': Permission.notification,
  'speech': Permission.speech,
};

// Reads each permission's status, requests them all at once as apps do, and
// reads them again, with the location service status. Prints one line that
// tests/flutter_permission_handler.py checks.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  Future<String> statuses() async {
    final parts = <String>[];
    for (final entry in permissions.entries) {
      parts.add('${entry.key}:${(await entry.value.status).name}');
    }
    return parts.join(',');
  }

  final before = await statuses();
  final requested = await permissions.values.toList().request();
  final answers = permissions.entries
      .map((entry) => '${entry.key}:${requested[entry.value]?.name}')
      .join(',');
  final after = await statuses();
  final service = await Permission.location.serviceStatus;
  final result = 'Permissions OK\nbefore=$before\nrequest=$answers\nafter=$after\n'
      'locationService=${service.name}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class PermissionHandlerProbe extends StatelessWidget {
  const PermissionHandlerProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Permission probe')),
        body: Center(
          child: FutureBuilder<String>(
            future: result,
            builder: (context, snapshot) {
              if (snapshot.hasError) {
                // ignore: avoid_print
                print('ycode-probe: error ${snapshot.error}');
              }
              return Text(
                snapshot.data ??
                    (snapshot.hasError ? 'Error: ${snapshot.error}' : 'Loading'),
                textAlign: TextAlign.center,
              );
            },
          ),
        ),
      ),
    );
  }
}
