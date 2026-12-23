import 'dart:typed_data';

import 'package:flutter/material.dart';

import 'app_localizations.dart';
import 'app_theme.dart';

class LoginAssistPairingView extends StatelessWidget {
  const LoginAssistPairingView({
    super.key,
    required this.ticketController,
    required this.busy,
    required this.onScan,
    required this.onConnect,
  });

  final TextEditingController ticketController;
  final bool busy;
  final VoidCallback onScan;
  final VoidCallback onConnect;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const _PairingIllustration(),
        const SizedBox(height: 16),
        Text(l10n.text('continueLogin'),
            style: const TextStyle(
                fontSize: 24,
                fontWeight: FontWeight.w700,
                color: CarryColors.ink)),
        const SizedBox(height: 8),
        Text(l10n.text('scanComputerCode'),
            style: const TextStyle(color: CarryColors.muted, height: 1.45)),
        const SizedBox(height: 20),
        ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 54),
          child: FilledButton.icon(
              onPressed: busy ? null : onScan,
              icon: const Icon(Icons.qr_code_scanner),
              label: Text(l10n.text('scanComputerPairing'))),
        ),
        const SizedBox(height: 16),
        CarryCard(
          child:
              Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(l10n.text('manualTakeover'),
                style: const TextStyle(
                    fontSize: 18,
                    fontWeight: FontWeight.w700,
                    color: CarryColors.ink)),
            const SizedBox(height: 6),
            Text(l10n.text('pasteOneTime'),
                style: const TextStyle(color: CarryColors.muted)),
            const SizedBox(height: 14),
            TextField(
                controller: ticketController,
                obscureText: true,
                autocorrect: false,
                enableSuggestions: false,
                enableIMEPersonalizedLearning: false,
                decoration:
                    InputDecoration(labelText: l10n.text('computerOneTime'))),
            const SizedBox(height: 12),
            SizedBox(
                width: double.infinity,
                child: OutlinedButton(
                    onPressed: busy ? null : onConnect,
                    child: Text(l10n.text('pairComputer')))),
          ]),
        ),
        const SizedBox(height: 12),
        CarryNotice(text: l10n.text('loginPrototypeNotice')),
      ],
    );
  }
}

class LoginAssistStatusCard extends StatelessWidget {
  const LoginAssistStatusCard({
    super.key,
    required this.origin,
    required this.phase,
    required this.phaseLabel,
    required this.busy,
    required this.onApprove,
    required this.onReloadTarget,
    required this.onHandBack,
  });

  final String origin;
  final String phase;
  final String phaseLabel;
  final bool busy;
  final VoidCallback onApprove;
  final VoidCallback onReloadTarget;
  final VoidCallback onHandBack;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return CarryCard(
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Text(l10n.text('currentLoginTarget'),
            style: const TextStyle(
                fontSize: 18,
                fontWeight: FontWeight.w700,
                color: CarryColors.ink)),
        const SizedBox(height: 8),
        SelectableText(origin,
            style: const TextStyle(fontSize: 16, color: CarryColors.ink)),
        const SizedBox(height: 10),
        _StatusPill(label: phaseLabel),
        const SizedBox(height: 8),
        Text(l10n.text('manualNoAi'),
            style: const TextStyle(color: CarryColors.muted)),
        if (phase == 'AwaitingUser') ...[
          const SizedBox(height: 16),
          SizedBox(
              width: double.infinity,
              child: FilledButton(
                  onPressed: busy ? null : onApprove,
                  child: Text(l10n.text('approveWebsite')))),
        ],
        if (phase == 'Suspended') ...[
          const SizedBox(height: 12),
          SizedBox(
              width: double.infinity,
              child: FilledButton(
                  onPressed: busy ? null : onReloadTarget,
                  child: Text(l10n.text('reloadTarget')))),
          const SizedBox(height: 8),
          SizedBox(
              width: double.infinity,
              child: OutlinedButton(
                  onPressed: busy ? null : onHandBack,
                  child: Text(l10n.text('loginDoneReturn')))),
        ],
      ]),
    );
  }
}

class LoginAssistViewportCard extends StatelessWidget {
  const LoginAssistViewportCard({
    super.key,
    required this.busy,
    required this.clicks,
    required this.pixels,
    required this.frame,
    required this.onRefreshFrame,
    required this.onExpandViewport,
    required this.onToggleClicks,
    required this.onTapPoint,
  });

  final bool busy;
  final bool clicks;
  final Uint8List? pixels;
  final Map<String, dynamic>? frame;
  final VoidCallback onRefreshFrame;
  final VoidCallback onExpandViewport;
  final ValueChanged<bool> onToggleClicks;
  final void Function(int x, int y, String revision) onTapPoint;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return CarryCard(
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        _SectionTitle(
            icon: Icons.pan_tool_outlined, title: l10n.text('screenOperation')),
        Row(children: [
          IconButton(
              onPressed: busy ? null : onRefreshFrame,
              icon: const Icon(Icons.refresh),
              tooltip: l10n.text('refreshViewport')),
          IconButton(
              onPressed: busy ? null : onExpandViewport,
              icon: const Icon(Icons.open_in_full),
              tooltip: l10n.text('expandViewport')),
          const Spacer(),
          Flexible(child: Text(l10n.text('screenTap'))),
          Switch(
              value: clicks,
              onChanged: busy || pixels == null ? null : onToggleClicks),
        ]),
        if (pixels != null && frame != null)
          LayoutBuilder(builder: (context, constraints) {
            final view = frame!['view'] as Map<String, dynamic>;
            final width = (view['width'] as num).toDouble();
            final height = (view['height'] as num).toDouble();
            return AspectRatio(
                aspectRatio: width / height,
                child: GestureDetector(
                    onTapUp: !clicks || busy
                        ? null
                        : (details) {
                            final x = (details.localPosition.dx /
                                        constraints.maxWidth *
                                        width)
                                    .floor() +
                                (view['x'] as int);
                            final y = (details.localPosition.dy /
                                        constraints.maxWidth *
                                        width)
                                    .floor() +
                                (view['y'] as int);
                            final revision = frame!['revision'] as String;
                            onTapPoint(x, y, revision);
                          },
                    child: Image.memory(pixels!,
                        fit: BoxFit.fill, gaplessPlayback: false)));
          }),
      ]),
    );
  }
}

class LoginAssistFillCard extends StatelessWidget {
  const LoginAssistFillCard({
    super.key,
    required this.fields,
    required this.selectedField,
    required this.inputController,
    required this.busy,
    required this.onFieldChanged,
    required this.onSend,
  });

  final List<Map<String, dynamic>> fields;
  final String? selectedField;
  final TextEditingController inputController;
  final bool busy;
  final ValueChanged<String?> onFieldChanged;
  final VoidCallback onSend;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return CarryCard(
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        _SectionTitle(
            icon: Icons.lock_outline, title: l10n.text('privateFill')),
        DropdownButtonFormField<String>(
            key: ValueKey(selectedField),
            initialValue: selectedField,
            isExpanded: true,
            decoration:
                InputDecoration(labelText: l10n.text('privateFillTitle')),
            items: fields
                .asMap()
                .entries
                .map((entry) => DropdownMenuItem(
                    value: entry.value['id'] as String,
                    child: Text('${{
                          'account': l10n.text('accountField'),
                          'password': l10n.text('password'),
                          'otp': l10n.text('verificationCode')
                        }[entry.value['kind']] ?? l10n.text('field')} ${entry.key + 1}')))
                .toList(),
            onChanged: busy ? null : onFieldChanged),
        const SizedBox(height: 12),
        TextField(
            controller: inputController,
            obscureText: true,
            autocorrect: false,
            enableSuggestions: false,
            enableIMEPersonalizedLearning: false,
            maxLength: 4096,
            enabled: !busy,
            decoration: InputDecoration(
                labelText: l10n.text('privateEntry'),
                border: const OutlineInputBorder()),
            onSubmitted: (_) => onSend()),
        SizedBox(
            width: double.infinity,
            child: FilledButton.icon(
                onPressed: busy || selectedField == null ? null : onSend,
                icon: const Icon(Icons.send),
                label: Text(l10n.text('fillTargetFields')))),
      ]),
    );
  }
}

class LoginAssistHandBackCard extends StatelessWidget {
  const LoginAssistHandBackCard({
    super.key,
    required this.busy,
    required this.onHandBack,
  });

  final bool busy;
  final VoidCallback onHandBack;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return CarryCard(
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        _SectionTitle(icon: Icons.undo, title: l10n.text('returnComputer')),
        const SizedBox(height: 4),
        Text(l10n.text('loginDoneRevoke'),
            style: const TextStyle(color: CarryColors.muted, height: 1.4)),
        const SizedBox(height: 12),
        SizedBox(
            width: double.infinity,
            child: OutlinedButton(
                onPressed: busy ? null : onHandBack,
                child: Text(l10n.text('loginDoneReturn')))),
      ]),
    );
  }
}

class _StatusPill extends StatelessWidget {
  const _StatusPill({required this.label});
  final String label;
  @override
  Widget build(BuildContext context) => DecoratedBox(
        decoration: BoxDecoration(
            color: CarryColors.mint, borderRadius: BorderRadius.circular(999)),
        child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
            child: Text(label,
                style: const TextStyle(
                    color: CarryColors.forest, fontWeight: FontWeight.w700))),
      );
}

class _SectionTitle extends StatelessWidget {
  const _SectionTitle({required this.icon, required this.title});
  final IconData icon;
  final String title;
  @override
  Widget build(BuildContext context) => Row(children: [
        Icon(icon, color: CarryColors.forest),
        const SizedBox(width: 8),
        Expanded(
            child: Text(title,
                style: const TextStyle(
                    fontSize: 18,
                    fontWeight: FontWeight.w700,
                    color: CarryColors.ink))),
      ]);
}

class _PairingIllustration extends StatelessWidget {
  const _PairingIllustration();
  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Wrap(
      alignment: WrapAlignment.center,
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 12,
      runSpacing: 8,
      children: [
        const Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            _IllustrationIcon(icon: Icons.phone_android_outlined),
            Padding(
              padding: EdgeInsets.symmetric(horizontal: 12),
              child: Icon(Icons.sync_alt, color: CarryColors.forest, size: 26),
            ),
            _IllustrationIcon(icon: Icons.laptop_mac_outlined),
          ],
        ),
        Text(l10n.text('manualTakeover'),
            style: const TextStyle(
                color: CarryColors.forest, fontWeight: FontWeight.w700)),
      ],
    );
  }
}

class _IllustrationIcon extends StatelessWidget {
  const _IllustrationIcon({required this.icon});
  final IconData icon;
  @override
  Widget build(BuildContext context) => DecoratedBox(
        decoration: const BoxDecoration(
            color: CarryColors.mint, shape: BoxShape.circle),
        child: Padding(
            padding: const EdgeInsets.all(14),
            child: Icon(icon, color: CarryColors.forest, size: 28)),
      );
}
