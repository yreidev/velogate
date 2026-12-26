import { Button, Card, Input, Label, TextField } from '@heroui/react';
import { Languages, Lock, ShieldCheck, Zap } from 'lucide-react';
import { type FormEvent, useState } from 'react';
import { api } from '../lib/api';
import { useI18n } from '../lib/i18n';

interface LoginViewProps {
  onSuccess: (username: string) => void;
}

export function LoginView({ onSuccess }: LoginViewProps) {
  const { lang, toggleLang, bi } = useI18n();
  const [username, setUsername] = useState('admin');
  const [password, setPassword] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setLoading(true);
    try {
      const res = await api.login(username.trim(), password);
      onSuccess(res.username);
    } catch {
      setError(
        bi(
          '用户名或密码错误（首次启动随机密码已打印在 Panel 启动日志中）',
          'Invalid username or password (check Panel startup logs for generated first-boot password)',
        ),
      );
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="relative flex min-h-screen items-center justify-center bg-background p-6">
      <div className="absolute top-4 right-4">
        <Button size="sm" variant="tertiary" onPress={toggleLang}>
          <Languages className="size-3.5" />
          <span className="font-mono text-xs">{lang === 'zh' ? 'EN' : '中文'}</span>
        </Button>
      </div>
      <div className="w-full max-w-md space-y-6">
        <div className="flex flex-col items-center gap-3 text-center">
          <div className="flex size-12 items-center justify-center rounded-2xl bg-accent/15 text-accent ring-1 ring-accent/25">
            <Zap className="size-6" />
          </div>
          <div className="space-y-1">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">
              VeloGate Panel
            </h1>
            <p className="text-sm text-muted">
              {bi(
                'AI API 网关双端省流与账单级观测控制台',
                'Lossless Dual-End AI Bandwidth & Billing Control Plane',
              )}
            </p>
          </div>
        </div>

        <Card className="rounded-2xl p-2">
          <Card.Header>
            <Card.Title className="flex items-center gap-2 text-base">
              <Lock className="size-4 text-muted" />
              {bi('管理员登录', 'Admin Sign In')}
            </Card.Title>
            <Card.Description>
              {bi(
                '使用 Argon2 保护的控制面凭据登录，支持管理多台单/双向计费前置节点。',
                'Sign in with Argon2id-protected credentials to manage unidirectional and bidirectional edge nodes.',
              )}
            </Card.Description>
          </Card.Header>
          <Card.Content>
            <form className="flex flex-col gap-4" onSubmit={handleSubmit}>
              <TextField name="username" value={username} onChange={setUsername}>
                <Label>{bi('用户名', 'Username')}</Label>
                <Input fullWidth autoComplete="username" placeholder="admin" />
              </TextField>
              <TextField name="password" value={password} onChange={setPassword}>
                <Label>{bi('密码', 'Password')}</Label>
                <Input
                  fullWidth
                  autoComplete="current-password"
                  placeholder={bi('输入管理员密码', 'Enter admin password')}
                  type="password"
                />
              </TextField>

              {error ? (
                <div className="rounded-xl bg-danger/10 px-3 py-2 text-xs text-danger">{error}</div>
              ) : null}

              <Button
                fullWidth
                isDisabled={loading || !username.trim() || !password}
                type="submit"
                variant="primary"
              >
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
