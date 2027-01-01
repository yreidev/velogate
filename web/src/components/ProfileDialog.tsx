import { Button } from '@heroui/react';
import { useMutation } from '@tanstack/react-query';
import {
  Camera,
  Check,
  KeyRound,
  Monitor,
  Moon,
  RotateCcw,
  Sun,
  Upload,
  User,
  X,
} from 'lucide-react';
import { type DragEvent, useEffect, useId, useRef, useState } from 'react';
import { type AdminProfile, api } from '../lib/api';
import { useI18n } from '../lib/i18n';
import { type ThemeMode, useTheme } from '../lib/theme';
import { Segment } from './ui';

export const AVATAR_PRESETS = [
  {
    id: 'preset:indigo',
    labelZh: '靛蓝',
    labelEn: 'Indigo',
    bgClass: 'from-blue-600 to-indigo-600',
    swatchClass: 'bg-gradient-to-br from-blue-500 to-indigo-600',
  },
  {
    id: 'preset:emerald',
    labelZh: '翡翠',
    labelEn: 'Emerald',
    bgClass: 'from-emerald-600 to-teal-600',
    swatchClass: 'bg-gradient-to-br from-emerald-500 to-teal-600',
  },
  {
    id: 'preset:cyan',
    labelZh: '天青',
    labelEn: 'Cyan',
    bgClass: 'from-sky-600 to-cyan-600',
    swatchClass: 'bg-gradient-to-br from-sky-500 to-cyan-600',
  },
  {
    id: 'preset:violet',
    labelZh: '星紫',
    labelEn: 'Violet',
    bgClass: 'from-violet-600 to-purple-600',
    swatchClass: 'bg-gradient-to-br from-violet-500 to-purple-600',
  },
  {
    id: 'preset:amber',
    labelZh: '琥珀',
    labelEn: 'Amber',
    bgClass: 'from-amber-600 to-orange-600',
    swatchClass: 'bg-gradient-to-br from-amber-500 to-orange-600',
  },
  {
    id: 'preset:rose',
    labelZh: '绯红',
    labelEn: 'Rose',
    bgClass: 'from-rose-600 to-pink-600',
    swatchClass: 'bg-gradient-to-br from-rose-500 to-pink-600',
  },
] as const;

const MAX_UPLOAD_BYTES = 5 * 1024 * 1024;

function isServerAvatarUrl(url: string): boolean {
  return url.startsWith('/api/auth/avatar');
}

function avatarInitial(displayName: string, username: string): string {
  const source = (displayName || username || 'V').trim();
  const first = Array.from(source)[0] ?? 'V';
  return first.toUpperCase();
}

export function AdminAvatar({
  displayName,
  username,
  avatarUrl,
  size = 'sm',
}: {
  displayName: string;
  username: string;
  avatarUrl: string;
  size?: 'sm' | 'md' | 'lg';
}) {
  const [imgFailed, setImgFailed] = useState(false);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset error state whenever avatar URL changes
  useEffect(() => {
    setImgFailed(false);
  }, [avatarUrl]);

  const sizeClass =
    size === 'lg'
      ? 'size-16 rounded-2xl text-xl'
      : size === 'md'
        ? 'size-10 rounded-xl text-sm'
        : 'size-8 rounded-xl text-xs';

  const preset = AVATAR_PRESETS.find((p) => p.id === avatarUrl) ?? AVATAR_PRESETS[0];

  if (isServerAvatarUrl(avatarUrl) && !imgFailed) {
    return (
      <div
        className={`relative shrink-0 overflow-hidden bg-surface-secondary ring-1 ring-border/80 ${sizeClass}`}
      >
        <img
          alt={displayName || username}
          className="size-full object-cover"
          src={avatarUrl}
          onError={() => setImgFailed(true)}
        />
      </div>
    );
  }

  return (
    <div
      aria-hidden="true"
      className={`flex shrink-0 select-none items-center justify-center bg-gradient-to-br font-semibold text-white ring-1 ring-white/15 ${preset.bgClass} ${sizeClass}`}
    >
      {avatarInitial(displayName, username)}
    </div>
  );
}

interface ProfileDialogProps {
  open: boolean;
  profile: AdminProfile;
  onClose: () => void;
  onUpdated: (next: AdminProfile) => void;
}

export function ProfileDialog({ open, profile, onClose, onUpdated }: ProfileDialogProps) {
  const { lang, bi } = useI18n();
  const { mode: themeMode, setMode: setThemeMode } = useTheme();
  const idPrefix = useId();
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const [tab, setTab] = useState<'profile' | 'password'>('profile');
  const [displayName, setDisplayName] = useState(profile.display_name);
  const [avatarUrl, setAvatarUrl] = useState(profile.avatar_url);
  const [dragActive, setDragActive] = useState(false);
  const [profileErr, setProfileErr] = useState<string | null>(null);
  const [profileOk, setProfileOk] = useState<string | null>(null);

  const [oldPwd, setOldPwd] = useState('');
  const [newPwd, setNewPwd] = useState('');
  const [confirmPwd, setConfirmPwd] = useState('');
  const [pwdErr, setPwdErr] = useState<string | null>(null);
  const [pwdOk, setPwdOk] = useState<string | null>(null);

  useEffect(() => {
    const dlg = dialogRef.current;
    if (!dlg) return;
    if (open && !dlg.open) {
      setTab('profile');
      setDisplayName(profile.display_name);
      setAvatarUrl(profile.avatar_url);
      setDragActive(false);
      setProfileErr(null);
      setProfileOk(null);
      setOldPwd('');
      setNewPwd('');
      setConfirmPwd('');
      setPwdErr(null);
      setPwdOk(null);
      dlg.showModal();
    } else if (!open && dlg.open) {
      dlg.close();
    }
  }, [open, profile]);

  const uploadAvatarMut = useMutation({
    mutationFn: (file: File) => api.uploadAvatar(file),
    onSuccess: (updated) => {
      setProfileErr(null);
      setAvatarUrl(updated.avatar_url);
      onUpdated(updated);
      setProfileOk(
        bi(
          '头像已上传并由服务端自动裁切为 256×256 PNG（已清除 EXIF）',
          'Avatar uploaded and processed server-side to 256×256 PNG (EXIF stripped)',
        ),
      );
    },
    onError: (err) => {
      setProfileOk(null);
      setProfileErr(
        err instanceof Error ? err.message : bi('头像上传失败', 'Avatar upload failed'),
      );
    },
  });

  const deleteAvatarMut = useMutation({
    mutationFn: () => api.deleteAvatar(),
    onSuccess: (updated) => {
      setProfileErr(null);
      setAvatarUrl(updated.avatar_url);
      onUpdated(updated);
      setProfileOk(bi('已移除自定义头像，恢复默认字母头像', 'Custom avatar removed'));
    },
    onError: (err) => {
      setProfileOk(null);
      setProfileErr(err instanceof Error ? err.message : bi('移除失败', 'Failed to remove avatar'));
    },
  });

  const saveProfileMut = useMutation({
    mutationFn: () =>
      api.updateProfile({
        display_name: displayName.trim(),
        avatar_url: avatarUrl,
      }),
    onSuccess: (updated) => {
      setProfileErr(null);
      onUpdated(updated);
      setProfileOk(bi('个人资料已保存', 'Profile saved'));
      setTimeout(() => onClose(), 400);
    },
    onError: (err) => {
      setProfileOk(null);
      setProfileErr(err instanceof Error ? err.message : bi('保存失败', 'Save failed'));
    },
  });

  const savePwdMut = useMutation({
    mutationFn: () => {
      setPwdErr(null);
      setPwdOk(null);
      if (newPwd.length < 10) {
        throw new Error(
          bi('新密码长度至少 10 位', 'New password must be at least 10 characters long'),
        );
      }
      if (newPwd !== confirmPwd) {
        throw new Error(bi('两次输入的新密码不一致', 'New passwords do not match'));
      }
      return api.changePassword(oldPwd, newPwd);
    },
    onSuccess: () => {
      setOldPwd('');
      setNewPwd('');
      setConfirmPwd('');
      setPwdErr(null);
      setPwdOk(
        bi('控制台密码已更新，当前会话已自动刷新', 'Console password updated; session refreshed'),
      );
    },
    onError: (err) => {
      setPwdOk(null);
      setPwdErr(
        err instanceof Error ? err.message : bi('修改密码失败', 'Failed updating password'),
      );
    },
  });

  const triggerUpload = (file: File | undefined) => {
    if (!file) return;
    setProfileErr(null);
    setProfileOk(null);
    if (!/^image\/(png|jpeg|webp|gif)$/.test(file.type)) {
      setProfileErr(
        bi(
          '仅支持 PNG、JPG、WebP 或 GIF 图片',
          'Only PNG, JPEG, WebP, or GIF images are supported',
        ),
      );
      return;
    }
    if (file.size > MAX_UPLOAD_BYTES) {
      setProfileErr(bi('图片不能超过 5 MiB', 'Image must be 5 MiB or smaller'));
      return;
    }
    uploadAvatarMut.mutate(file);
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragActive(false);
    triggerUpload(e.dataTransfer.files?.[0]);
  };

  const hasCustomImage = isServerAvatarUrl(avatarUrl);

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={`${idPrefix}-title`}
      className="m-auto w-full max-w-md rounded-2xl border border-border bg-surface p-0 text-foreground shadow-2xl"
      onClose={() => {
        onClose();
      }}
    >
      <div className="space-y-4 p-5">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h1 className="text-base font-semibold text-foreground" id={`${idPrefix}-title`}>
              {bi('个人资料与安全', 'Profile & Security')}
            </h1>
            <p className="mt-0.5 text-xs leading-relaxed text-muted">
              {bi(
                '上传自定义头像、设置显示昵称与界面主题，或快捷修改登录密码。',
                'Upload your avatar, customize display name & theme, or update your password.',
              )}
            </p>
          </div>
          <Button
            isIconOnly
            aria-label={bi('关闭窗口', 'Close dialog')}
            size="sm"
            variant="ghost"
            onPress={onClose}
          >
            <X className="size-4" />
          </Button>
        </div>

        <Segment
          aria-label={bi('设置分组', 'Settings section')}
          selectedKey={tab}
          size="sm"
          onSelectionChange={(k) => setTab(String(k) as 'profile' | 'password')}
        >
          <Segment.Item id="profile">
            <span className="inline-flex items-center gap-1.5">
              <User className="size-3.5" />
              {bi('头像与资料', 'Avatar & Profile')}
            </span>
          </Segment.Item>
          <Segment.Item id="password">
            <span className="inline-flex items-center gap-1.5">
              <KeyRound className="size-3.5" />
              {bi('修改密码', 'Password')}
            </span>
          </Segment.Item>
        </Segment>

        {tab === 'profile' ? (
          <form
            className="space-y-4"
            onSubmit={(e) => {
              e.preventDefault();
              saveProfileMut.mutate();
            }}
          >
            {/* Server-Processed Avatar Upload Dropzone */}
            <section
              aria-label={bi('自定义头像上传区', 'Custom avatar upload area')}
              className={`flex items-center gap-4 rounded-2xl border border-dashed p-3.5 transition-colors ${
                dragActive
                  ? 'border-accent bg-accent/10'
                  : 'border-border/80 bg-surface-secondary/40'
              }`}
              onDragLeave={() => setDragActive(false)}
              onDragOver={(e) => {
                e.preventDefault();
                setDragActive(true);
              }}
              onDrop={handleDrop}
            >
              <button
                aria-label={bi('点击上传自定义头像', 'Click to upload custom avatar')}
                className="group relative shrink-0 rounded-2xl outline-none focus-visible:ring-2 focus-visible:ring-accent"
                disabled={uploadAvatarMut.isPending}
                type="button"
                onClick={() => fileInputRef.current?.click()}
              >
                <AdminAvatar
                  avatarUrl={avatarUrl}
                  displayName={displayName}
                  size="lg"
                  username={profile.username}
                />
                <span className="absolute inset-0 flex items-center justify-center rounded-2xl bg-black/45 text-white opacity-0 transition-opacity group-hover:opacity-100">
                  <Camera className="size-5" />
                </span>
              </button>

              <div className="min-w-0 flex-1 space-y-2">
                <div>
                  <div className="truncate text-sm font-semibold text-foreground">
                    {displayName.trim() || bi('控制台管理员', 'Console Admin')}
                  </div>
                  <div className="text-[11px] leading-relaxed text-muted">
                    {bi(
                      '支持拖拽或上传 PNG/JPG/WebP/GIF（≤5 MiB），由服务端自动居中裁切为 256×256 并清除 EXIF',
                      'Drag & drop or upload PNG/JPG/WebP/GIF (≤5 MiB); auto-cropped to 256×256 & EXIF-stripped on server',
                    )}
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <input
                    ref={fileInputRef}
                    accept="image/png,image/jpeg,image/webp,image/gif"
                    className="hidden"
                    type="file"
                    onChange={(e) => {
                      triggerUpload(e.target.files?.[0]);
                      e.target.value = '';
                    }}
                  />
                  <Button
                    isDisabled={uploadAvatarMut.isPending}
                    size="sm"
                    variant="secondary"
                    onPress={() => fileInputRef.current?.click()}
                  >
                    <Upload className="size-3.5" />
                    {uploadAvatarMut.isPending
                      ? bi('服务端处理中…', 'Processing…')
                      : bi('上传头像', 'Upload Image')}
                  </Button>
                  {hasCustomImage ? (
                    <Button
                      isDisabled={deleteAvatarMut.isPending}
                      size="sm"
                      variant="tertiary"
                      onPress={() => deleteAvatarMut.mutate()}
                    >
                      <RotateCcw className="size-3.5" />
                      {bi('移除图片', 'Remove')}
                    </Button>
                  ) : null}
                </div>
              </div>
            </section>

            {/* Built-in Gradient Monogram Presets (fallback when not using uploaded image) */}
            <div className="space-y-1.5">
              <span className="text-xs font-medium text-foreground">
                {bi('或选择内置默认头像底色', 'Or choose default monogram theme')}
              </span>
              <div className="flex flex-wrap items-center gap-2">
                {AVATAR_PRESETS.map((preset) => {
                  const selected =
                    !hasCustomImage &&
                    (avatarUrl === preset.id || (!avatarUrl && preset.id === 'preset:indigo'));
                  return (
                    <button
                      key={preset.id}
                      aria-label={lang === 'en' ? preset.labelEn : preset.labelZh}
                      className={`relative flex size-8 items-center justify-center rounded-xl transition-transform hover:scale-105 ${preset.swatchClass} ${
                        selected ? 'ring-2 ring-foreground ring-offset-2 ring-offset-surface' : ''
                      }`}
                      title={lang === 'en' ? preset.labelEn : preset.labelZh}
                      type="button"
                      onClick={() => {
                        setAvatarUrl(preset.id);
                        setProfileErr(null);
                      }}
                    >
                      {selected ? <Check className="size-3.5 text-white" /> : null}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Display Name */}
            <div className="flex flex-col gap-1">
              <label className="text-xs font-medium text-foreground" htmlFor={`${idPrefix}-name`}>
                {bi('显示昵称', 'Display Name')}
              </label>
              <input
                className="h-9 rounded-xl border border-border bg-background px-3 text-base text-foreground sm:text-sm"
                id={`${idPrefix}-name`}
                maxLength={48}
                placeholder={bi('例如：Akuma / 运维负责人', 'e.g. Akuma / Ops Lead')}
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
              />
            </div>

            {/* Theme Preference */}
            <div className="flex flex-col gap-1.5">
              <span className="text-xs font-medium text-foreground">
                {bi('界面主题（本地记忆）', 'Appearance Theme (Remembered)')}
              </span>
              <Segment
                aria-label={bi('界面主题', 'Appearance theme')}
                selectedKey={themeMode}
                size="sm"
                onSelectionChange={(k) => setThemeMode(String(k) as ThemeMode)}
              >
                <Segment.Item id="system">
                  <span className="inline-flex items-center gap-1">
                    <Monitor className="size-3.5" />
                    {bi('跟随浏览器', 'System')}
                  </span>
                </Segment.Item>
                <Segment.Item id="light">
                  <span className="inline-flex items-center gap-1">
                    <Sun className="size-3.5" />
                    {bi('亮色', 'Light')}
                  </span>
                </Segment.Item>
                <Segment.Item id="dark">
                  <span className="inline-flex items-center gap-1">
                    <Moon className="size-3.5" />
                    {bi('暗色', 'Dark')}
                  </span>
                </Segment.Item>
              </Segment>
            </div>

            {profileErr ? (
              <div
                className="rounded-xl bg-danger/10 px-3 py-2 text-xs leading-relaxed text-danger"
                role="alert"
              >
                {profileErr}
              </div>
            ) : null}
            {profileOk ? (
              <div
                className="rounded-xl bg-success/10 px-3 py-2 text-xs leading-relaxed text-success"
                role="status"
              >
                {profileOk}
              </div>
            ) : null}

            <div className="flex items-center justify-end gap-2 pt-1">
              <Button size="sm" variant="secondary" onPress={onClose}>
                {bi('关闭', 'Close')}
              </Button>
              <Button
                isDisabled={saveProfileMut.isPending}
                size="sm"
                type="submit"
                variant="primary"
              >
                {saveProfileMut.isPending
                  ? bi('保存中…', 'Saving…')
                  : bi('保存资料', 'Save Profile')}
              </Button>
            </div>
          </form>
        ) : (
          <form
            className="space-y-3"
            onSubmit={(e) => {
              e.preventDefault();
              savePwdMut.mutate();
            }}
          >
            <div className="flex flex-col gap-1">
              <label
                className="text-xs font-medium text-foreground"
                htmlFor={`${idPrefix}-old-pwd`}
              >
                {bi('当前密码', 'Current Password')}
              </label>
              <input
                autoComplete="current-password"
                className="h-9 rounded-xl border border-border bg-background px-3 text-base text-foreground sm:text-sm"
                id={`${idPrefix}-old-pwd`}
                placeholder={bi('输入当前登录密码', 'Enter current password')}
                required
                type="password"
                value={oldPwd}
                onChange={(e) => setOldPwd(e.target.value)}
              />
            </div>
            <div className="flex flex-col gap-1">
              <label
                className="text-xs font-medium text-foreground"
                htmlFor={`${idPrefix}-new-pwd`}
              >
                {bi('新密码（至少 10 位）', 'New Password (min 10 chars)')}
              </label>
              <input
                autoComplete="new-password"
                className="h-9 rounded-xl border border-border bg-background px-3 text-base text-foreground sm:text-sm"
                id={`${idPrefix}-new-pwd`}
                minLength={10}
                placeholder={bi('建议字母 + 数字 + 符号', 'Letters + digits + symbols')}
                required
                type="password"
                value={newPwd}
                onChange={(e) => setNewPwd(e.target.value)}
              />
            </div>
            <div className="flex flex-col gap-1">
              <label
                className="text-xs font-medium text-foreground"
                htmlFor={`${idPrefix}-confirm-pwd`}
              >
                {bi('确认新密码', 'Confirm New Password')}
              </label>
              <input
                autoComplete="new-password"
                className="h-9 rounded-xl border border-border bg-background px-3 text-base text-foreground sm:text-sm"
                id={`${idPrefix}-confirm-pwd`}
                minLength={10}
                placeholder={bi('再次输入新密码', 'Re-enter new password')}
                required
                type="password"
                value={confirmPwd}
                onChange={(e) => setConfirmPwd(e.target.value)}
              />
            </div>

            {pwdErr ? (
              <div
                className="rounded-xl bg-danger/10 px-3 py-2 text-xs leading-relaxed text-danger"
                role="alert"
              >
                {pwdErr}
              </div>
            ) : null}
            {pwdOk ? (
              <div
                className="rounded-xl bg-success/10 px-3 py-2 text-xs leading-relaxed text-success"
                role="status"
              >
                {pwdOk}
              </div>
            ) : null}

            <div className="flex items-center justify-end gap-2 pt-2">
              <Button size="sm" variant="secondary" onPress={onClose}>
                {bi('关闭', 'Close')}
              </Button>
              <Button
                isDisabled={!oldPwd || !newPwd || savePwdMut.isPending}
                size="sm"
                type="submit"
                variant="primary"
              >
                <KeyRound className="size-3.5" />
                {savePwdMut.isPending
                  ? bi('更新中…', 'Updating…')
                  : bi('更新密码', 'Update Password')}
              </Button>
            </div>
          </form>
        )}
      </div>
    </dialog>
  );
}
