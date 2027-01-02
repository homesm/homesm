// "Move to another home", on a device's page for an administrator of an
// installation of several homes: the home it goes to; it leaves its room,
// takes its history along, and the documents of this home no longer find
// it. Loaded when first opened.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, InstallationHome } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Button, SelectField } from '../kit/kit';
import { errorText } from '../state/errors';
import { devices } from '../state/live';
import { system } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';

export function MoveHomeDialog({ device, onClose }: { device: Device; onClose: () => void }) {
  const [homes, setHomes] = useState<InstallationHome[] | null>(null);
  const [to, setTo] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [, go] = useLocation();
  useEffect(() => {
    api.installation().then(
      (i) => {
        const others = i.homes.filter((h) => h.id !== device.home);
        setHomes(others);
        setTo(others[0]?.id ?? '');
      },
      (e) => setError(errorText(e)),
    );
  }, [device.id]);
  const move = async () => {
    const target = homes?.find((h) => h.id === to);
    if (!target) return;
    setBusy(true);
    setError(null);
    try {
      await api.patchDevice(device.id, { home: target.id });
      devices.value = (devices.peek() ?? []).filter((d) => d.id !== device.id);
      toast({ tone: 'ok', text: t('device.moved', { name: device.name, home: target.name }) });
      onClose();
      go('/');
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('device.move_title', { name: device.name })}
      description={t('device.move_text', { home: system.value?.name ?? '' })}
      size="sm"
      onSubmit={() => void move()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!to}>
            {t('device.move_yes')}
          </Button>
        </>
      }
    >
      {homes && <SelectField label={t('device.move_to')} value={to} onValue={setTo} options={homes.map((h) => ({ value: h.id, label: h.name }))} />}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}
