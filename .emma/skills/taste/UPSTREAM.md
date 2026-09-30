# Upstream

`SKILL.md` 是第三方 skill 的原样副本，**不要手工编辑**。改动会在下次同步时丢失。

- 来源：https://github.com/Leonxlnx/taste-skill
- 文件：`skills/taste-skill/SKILL.md`（上游的 v2，frontmatter 名为 `design-taste-frontend`）
- 提交：`ccbc15639c97057cbfcf32ecebc38ef716e4bb37`（2026-08-24）
- 许可：MIT，见同目录 `LICENSE`

## 同步新版本

```
git clone --depth 1 https://github.com/Leonxlnx/taste-skill.git <tmp>
cp <tmp>/skills/taste-skill/SKILL.md emma/skills/taste/SKILL.md
cp <tmp>/LICENSE emma/skills/taste/LICENSE
```

然后把上面的提交号和日期更新成新的。

## 用它的时候要知道的两件事

1. **它有明确的适用范围。** 上游 `## 13. OUT OF SCOPE` 写明它不管：仪表盘、密集产品 UI、后台管理页、数据表格、多步表单/向导、代码编辑器、原生移动端、实时���作界面。遇到这些场景它会自己声明"这个我不管"并让你去用别的工具。shape 在派它之前应当先判断页面类型。
2. **它默认按 React/Next.js + Tailwind 的项目代码来写。** 而 shape 要的是单文件 `demo.html`。派它的时候必须说清输出形态，否则它会去读 `package.json` 并生成组件文件。
