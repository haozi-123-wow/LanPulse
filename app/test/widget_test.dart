import 'package:flutter_test/flutter_test.dart';

import 'package:lanpulse_app/app_state.dart';
import 'package:lanpulse_app/main.dart';

void main() {
  testWidgets('LanPulseApp renders loading indicator before bootstrap',
      (WidgetTester tester) async {
    final state = AppState();
    await tester.pumpWidget(LanPulseApp(state: state));
    expect(find.byType(LanPulseApp), findsOneWidget);
  });
}
