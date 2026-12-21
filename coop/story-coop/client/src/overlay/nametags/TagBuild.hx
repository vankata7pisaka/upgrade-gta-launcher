import haxe.macro.Context;
import haxe.macro.Expr;
class TagBuild {
    public static macro function fields():Array<Field> {
        var fields = Context.getBuildFields();
        for (field in ["playerTag", "joinAlert", "debugMenu", "sessionBar", "menu2"]) fields.push({name:field, access:[APublic], kind:FVar(macro:Dynamic), pos:Context.currentPos()});
        return fields;
    }
}
