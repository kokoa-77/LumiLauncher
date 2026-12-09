import { createHashRouter } from "react-router";
import { RouteErrorFallback } from "./components/ErrorBoundary";

import { AppShell } from "./layouts/AppShell";
import { HomePage } from "./pages/HomePage";

export const router = createHashRouter([
  {
    path: "/",
    element: <AppShell />,
    errorElement: <RouteErrorFallback />,
    children: [
      { index: true, element: <HomePage /> },
      {
        path: "instances",
        lazy: async () => ({ Component: (await import("./pages/InstancesPage")).InstancesPage }),
      },
      {
        path: "instances/:id",
        lazy: async () => ({
          Component: (await import("./pages/InstanceDetailPage")).InstanceDetailPage,
        }),
      },
      {
        path: "discover",
        lazy: async () => ({ Component: (await import("./pages/DiscoverPage")).DiscoverPage }),
      },
      {
        path: "discover/:source/:projectId",
        lazy: async () => ({ Component: (await import("./pages/ProjectPage")).ProjectPage }),
      },
      {
        path: "lab",
        lazy: async () => ({ Component: (await import("./pages/LabPage")).LabPage }),
      },
      {
        path: "lab/:toolId",
        lazy: async () => ({ Component: (await import("./pages/LabPage")).LabPage }),
      },
      {
        path: "link",
        lazy: async () => ({ Component: (await import("./pages/LinkPage")).LinkPage }),
      },
      // 组件展示页：只在开发版里有，正式包里这一项和整个页面都会被删掉
      ...(import.meta.env.DEV
        ? [
            {
              path: "dev/components",
              lazy: async () => ({
                Component: (await import("./dev/ComponentsPage")).ComponentsPage,
              }),
            },
          ]
        : []),
    ],
  },
  // 设计系统页：开发版专用，不套外壳（标题栏、侧栏、内容板），整页自己滚动，截图矩阵能一次截全
  ...(import.meta.env.DEV
    ? [
        {
          path: "/dev/system",
          lazy: async () => ({
            Component: (await import("./dev/DesignSystemPage")).DesignSystemPage,
          }),
        },
      ]
    : []),
]);
