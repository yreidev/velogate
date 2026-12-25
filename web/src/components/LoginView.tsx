import { Button, Card, Input, Label, TextField } from '@heroui/react';
import { Lock, ShieldCheck, Zap } from 'lucide-react';
import { useState, type FormEvent } from 'react';
import { api } from '../lib/api';

interface LoginViewProps {
  onSuccess: (username: string) => void;
}

export function LoginView({ onSuccess }: LoginViewProps) {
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
      setError('用户名或密码错误（首次启动随机密码已打印在 Panel 启动日志中）');
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="flex min-h-screen items-center justify-center bg-background p-6">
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
              AI API 网关双端省流与账单级观测控制台
            </p>
          </div>
        </div>

        <Card className="rounded-2xl p-2">
          <Card.Header>
            <Card.Title className="flex items-center gap-2 text-base">
              <Lock className="size-4 text-muted" />
              管理员登录
            </Card.Title>
            <Card.Description>
              使用 Argon2 保护的控制面凭据登录，支持管理多台单/双向计费前置节点。
            </Card.Description>
          </Card.Header>
          <Card.Content>
            <form className="flex flex-col gap-4" onSubmit={handleSubmit}>
              <TextField name="username" value={username} onChange={setUsername}>
                <Label>用户名</Label>
                <Input fullWidth autoComplete="username" placeholder="admin" />
              </TextField>
              <TextField name="password" value={password} onChange={setPassword}>
                <Label>密码</Label>
                <Input
                  fullWidth
                  autoComplete="current-password"
                  placeholder="输入管理员密码"
                  type="password"
                />
              </TextField>

              {error ? (
                <div className="rounded-xl bg-danger/10 px-3 py-2 text-xs text-danger">
                  {error}
                </div>
              ) : null}

              <Button
                fullWidth
                isDisabled={loading || !username.trim() || !password}
                type="submit"
                variant="primary"
              >
                <ShieldCheck className="size-4" />
                {loading ? '验证中…' : '进入控制台'}
              </Button>
            </form>
          </Card.Content>
        </Card>
      </div>
    </div>
  );
}
