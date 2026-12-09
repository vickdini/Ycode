import 'package:device_info_plus/device_info_plus.dart';
import 'package:flutter/material.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(DeviceInfoProbe(result: probe()));
}

// Reads IosDeviceInfo through device_info_plus and prints the fields that
// depend on the simulated device, with the ones that vary between machines
// (memory, disk, the vendor identifier, the kernel build) reduced to checks.
// tests/flutter_device_info.py compares the line with the device profile.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  final info = await DeviceInfoPlugin().iosInfo;
  final uts = info.utsname;
  final uuid = RegExp(r'^[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}$');
  final failures = <String>[
    if (info.identifierForVendor == null || !uuid.hasMatch(info.identifierForVendor!))
      'identifierForVendor=${info.identifierForVendor}',
    if (info.physicalRamSize <= 0) 'physicalRamSize=${info.physicalRamSize}',
    if (info.availableRamSize <= 0 || info.availableRamSize > info.physicalRamSize)
      'availableRamSize=${info.availableRamSize}',
    if (info.totalDiskSize <= 0 || info.freeDiskSize <= 0 || info.freeDiskSize > info.totalDiskSize)
      'disk=${info.freeDiskSize}/${info.totalDiskSize}',
    if (!uts.version.startsWith('Darwin Kernel Version ${uts.release}'))
      'version=${uts.version}',
    if (!RegExp(r'^\d+\.\d+\.\d+$').hasMatch(uts.release)) 'release=${uts.release}',
    if (uts.nodename.isEmpty) 'nodename empty',
  ];
  final fields = [
    'name=${info.name}',
    'systemName=${info.systemName}',
    'systemVersion=${info.systemVersion}',
    'model=${info.model}',
    'localizedModel=${info.localizedModel}',
    'modelName=${info.modelName}',
    'machine=${uts.machine}',
    'sysname=${uts.sysname}',
    'physical=${info.isPhysicalDevice}',
    'onMac=${info.isiOSAppOnMac}',
    'onVision=${info.isiOSAppOnVision}',
    'vendor=${info.identifierForVendor}',
  ];
  final result = failures.isEmpty
      ? 'Device info OK\n${fields.join('\n')}'
      : 'Mismatched device info: ${failures.join(', ')}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class DeviceInfoProbe extends StatelessWidget {
  const DeviceInfoProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Device info probe')),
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
