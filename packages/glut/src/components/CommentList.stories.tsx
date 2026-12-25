import type { Meta, StoryObj } from "@storybook/react-vite";
import { Comment, CommentList } from "./CommentList.tsx";

const meta = {
  title: "Data/CommentList",
  component: CommentList,
  render: () => (
    <div style={{ maxWidth: 440 }}>
      <CommentList aria-label="Comments">
        <Comment author="coder" time="10:02" dateTime="2026-05-04T10:02:00Z">
          <p>
            Safari blocks the download because it starts after an <code>await</code>. The link is now created first.
          </p>
        </Comment>
        <Comment author="System" tone="system" time="10:09">
          <p>The team was stopped by an error.</p>
        </Comment>
        <Comment author="You" tone="own" time="11:30">
          <p>Please add a test for that, too.</p>
        </Comment>
      </CommentList>
    </div>
  ),
} satisfies Meta<typeof CommentList>;
export default meta;

export const Default: StoryObj<typeof meta> = {};
