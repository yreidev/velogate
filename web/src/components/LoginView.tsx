import { Button, Card, Input, Label, TextField } from '@heroui/react';
import { Eye, EyeOff, Languages, Lock, Monitor, Moon, ShieldCheck, Sun, Zap } from 'lucide-react';
import { type FormEvent, useState } from 'react';
import { api } from '../lib/api';
import { useI18n } from '../lib/i18n';
import { useTheme } from '../lib/theme';

interface LoginViewProps {
  onSuccess: (username: string) => void;
}

export function LoginView({ onSuccess }: LoginViewProps) {
  const { lang, toggleLang, bi } = useI18n();
  const { mode: themeMode, resolved: resolvedTheme, cycleMode: cycleTheme } = useTheme();
  const [password, setPassword] = useState('');
  const [showPassword, setShowPassword] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!password) return;
    setError(null);
    setLoading(true);
    try {
      const res = await api.login(password);
      onSuccess(res.username);
    } catch {
      setError(
        bi(
          '密码错误（首次启动生成的随机密码可在 Panel 启动日志中查看）',
          'Incorrect password (check Panel startup logs for the generated first-boot password)',
        ),
      );
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="relative flex min-h-screen items-center justify-center bg-background p-6">
      <div className="absolute top-4 right-4 flex items-center gap-1.5">
        <Button size="sm" variant="tertiary" onPress={toggleLang}>
          <Languages className="size-3.5" />
          <span className="font-mono text-xs">{lang === 'zh' ? 'EN' : '中文'}</span>
        </Button>
        <Button
          isIconOnly
          aria-label={
            themeMode === 'system'
              ? bi(
                  `切换明暗主题（当前：跟随浏览器 · ${resolvedTheme === 'dark' ? '暗色' : '亮色'}）`,
                  `Switch theme (System · ${resolvedTheme})`,
                )
              : themeMode === 'dark'
                ? bi('切换明暗主题（当前：暗色）', 'Switch theme (Dark)')
                : bi('切换明暗主题（当前：亮色）', 'Switch theme (Light)')
          }
          size="sm"
          variant="tertiary"
          onPress={cycleTheme}
        >
          {themeMode === 'system' ? (
            <Monitor className="size-4" />
          ) : themeMode === 'dark' ? (
            <Moon className="size-4" />
          ) : (
            <Sun className="size-4" />
          )}
        </Button>
      </div>
      <div className="w-full max-w-sm space-y-6">
        <div className="flex flex-col items-center gap-3 text-center">
          <div className="flex size-12 items-center justify-center rounded-2xl bg-accent/15 text-accent ring-1 ring-accent/25">
            <Zap className="size-6" />
          </div>
          <div className="space-y-1">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">VeloGate</h1>
            <p className="text-sm text-muted">
              {bi('AI API 网关无损压缩与流量控制面板', 'Lossless AI API Bandwidth & Fleet Console')}
            </p>
          </div>
        </div>

        <Card className="rounded-2xl p-2">
          <Card.Header>
            <Card.Title className="flex items-center gap-2 text-base">
              <Lock className="size-4 text-muted" />
              {bi('输入密码解锁', 'Unlock Console')}
            </Card.Title>
            <Card.Description>
              {bi(
                '单用户管理面板，输入管理员密码即可查看流量节省、热改策略与远程升级节点。',
                'Single-admin console. Enter your password to manage traffic savings, hot policies, and OTA updates.',
              )}
            </Card.Description>
          </Card.Header>
          <Card.Content>
            <form className="flex flex-col gap-4" onSubmit={handleSubmit}>
              <TextField name="password" value={password} onChange={setPassword}>
                <Label>{bi('管理员密码', 'Admin Password')}</Label>
                <div className="relative">
                  <Input
                    fullWidth
                    autoComplete="current-password"
                    autoFocus
                    className="pr-10"
                    placeholder={bi('请输入控制台密码', 'Enter console password')}
                    type={showPassword ? 'text' : 'password'}
                  />
                  <button
                    aria-label={
                      showPassword
                        ? bi('隐藏密码', 'Hide password')
                        : bi('显示密码', 'Show password')
                    }
                    className="absolute top-1/2 right-2.5 -translate-y-1/2 rounded-lg p-1 text-muted transition-colors hover:text-foreground"
                    type="button"
                    onClick={() => setShowPassword((v) => !v)}
                  >
                    {showPassword ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                  </button>
                </div>
              </TextField>

              {error ? (
                <div
                  className="rounded-xl bg-danger/10 px-3 py-2 text-xs leading-relaxed text-danger"
                  role="alert"
                >
                  {error}
                </div>
              ) : null}

              <Button fullWidth isDisabled={loading || !password} type="submit" variant="primary">
                <ShieldCheck className="size-4" />
                {loading ? bi('验证中…', 'Verifying…') : bi('进入控制台', 'Open Console')}
              </Button>
            </form>
          </Card.Content>
        </Card>
      </div>
    </div>
  );
}
